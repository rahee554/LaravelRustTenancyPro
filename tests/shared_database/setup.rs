//! The application, the login, the database and the migration of `shared_database_live.rs`.

use std::convert::Infallible;

use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection};
use laravel::http::{Middleware, Next, Request, Response};
use laravel_rust_tenancy_pro::middleware::{TenantConnection, TenantContext};
use laravel_rust_tenancy_pro::pool::{PoolBudget, PoolLimits};
use laravel_rust_tenancy_pro::queue::{JobPolicy, run_in_tenant};
use laravel_rust_tenancy_pro::shared_database::{SharedDatabase, protect_table};
use laravel_rust_tenancy_pro::{ConnectionSettings, DefaultConnection, Tenant, TenantStatus};

use crate::secrets;
use crate::support::{self, ADMIN, Server, check, err, register, run};

pub const DB: &str = "tp_pg_shared";
pub const LOGIN: &str = "tp_pg_shared_app";
/// An ordinary role without any power, which owns a function.
pub const DEFINER: &str = "tp_pg_shared_definer";
/// The table owner's connection; here the superuser of the URL.
pub const OWNER: &str = "tp_pg_shared_owner";
pub const TITLES: &str = "SELECT coalesce(string_agg(title, ',' ORDER BY title), '') FROM orders";
pub const COUNT: &str = "SELECT count(*) FROM orders";
/// "insufficient privilege", which row security also answers with.
pub const DENIED: &[&str] = &["42501"];

/// The resolver's product for tenant `id`, made the public way.
pub async fn context(id: &str) -> TenantContext {
    let load =
        |id| async move { Ok::<_, Infallible>(Some(Tenant::shared(id, TenantStatus::Active))) };
    run_in_tenant(
        Some(id),
        JobPolicy::default(),
        load,
        |ctx| async move { ctx },
    )
    .await
    .expect("a valid tenant")
}

struct Resolver;

impl Middleware for Resolver {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let id = request.header("x-tenant").map(str::to_owned);
        if let Some(id) = id {
            request.extensions_mut().insert(context(&id).await);
        }
        Ok(next.run(request).await)
    }
}

/// A handler that knows nothing about tenants, and forgets every filter.
pub async fn list() -> laravel::Result<String> {
    let titles = db::default_connection()?.query(TITLES).scalar::<String>();
    Ok(titles.await?.unwrap_or_default())
}

pub async fn add() -> laravel::Result<String> {
    let sql = "INSERT INTO orders (title) VALUES ('http')";
    db::default_connection()?.query(sql).statement().await?;
    list().await
}

pub async fn add_and_fail() -> laravel::Result<String> {
    let sql = "INSERT INTO orders (title) VALUES ('lost')";
    db::default_connection()?.query(sql).statement().await?;
    Err(laravel::Error::msg("after the insert"))
}

pub fn shared_on(name: &str) -> SharedDatabase {
    SharedDatabase::new(DefaultConnection::new(name).unwrap())
}

pub fn app() -> Application {
    let server = support::url().and_then(|url| Server::parse(&url).ok());
    let limits = PoolLimits::new(1, 10, 10).unwrap();
    let timeouts = ConnectionSettings {
        acquire_timeout: std::time::Duration::from_secs(10).into(),
        idle_timeout: std::time::Duration::from_secs(30).into(),
    };
    let tenancy = TenantConnection::new(PoolBudget::new(limits), timeouts)
        .with_shared_database(shared_on(DB));
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let Some(server) = &server else { return };
            let admin = ConnectionConfig::new(server.url_for(&server.database));
            config.database.connections.insert(ADMIN.into(), admin);
            config.database.default = ADMIN.into();
        })
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                let one = tenancy.clone();
                route
                    .get("/list", list)
                    .middleware(Resolver)
                    .middleware(one);
                let two = tenancy.clone();
                route.get("/add", add).middleware(Resolver).middleware(two);
                route
                    .get("/fail", add_and_fail)
                    .middleware(Resolver)
                    .middleware(tenancy);
            });
        })
        .create()
}

pub async fn reset(admin: &Connection) {
    let _ = run(admin, &format!("DROP DATABASE IF EXISTS {DB} WITH (FORCE)")).await;
    for role in [LOGIN, DEFINER] {
        let _ = run(admin, &format!("DROP ROLE IF EXISTS {role}")).await;
    }
}

/// What the operator and the migration do, as `docs/GUIDE.md` describes it. The shared connection
/// has one physical connection, so every tenant reuses it.
pub async fn set_up(server: &Server, admin: &Connection) -> Result<(), String> {
    let password = secrets::random_password();
    let login = format!(
        "CREATE ROLE {LOGIN} LOGIN PASSWORD '{password}' NOSUPERUSER NOBYPASSRLS NOCREATEROLE"
    );
    secrets::run_holding(admin, login, &password, "create the login").await?;
    run(admin, &format!("CREATE DATABASE {DB}")).await?;
    let owner = register(OWNER, server.url_for(DB))?;
    let shared = ConnectionConfig::new(server.url_as(LOGIN, &password, DB)).max_connections(1);
    db::manager().add_connection(DB, shared);

    let refused = shared_on(DB).problems().await.map_err(err("problems"))?;
    let expected = refused.iter().any(|line| line.contains("TEMPORARY"));
    check(expected, "a new database lets PUBLIC make temporary tables")?;
    run(
        &owner,
        &format!("REVOKE TEMPORARY ON DATABASE {DB} FROM PUBLIC"),
    )
    .await?;
    // Only PostgreSQL 14 and older need this one.
    run(&owner, "REVOKE CREATE ON SCHEMA public FROM PUBLIC").await?;
    run(&owner, &format!("GRANT USAGE ON SCHEMA public TO {LOGIN}")).await?;

    let mut tx = owner.begin().await.map_err(err("begin"))?;
    tx.schema()
        .create("orders", |table| {
            table.id();
            table.string("tenant_id").length(64);
            table.string("title");
            table.index(["tenant_id", "id"]);
        })
        .await
        .map_err(err("create orders"))?;
    // Twice: a migration that protects a table again changes nothing.
    for _ in 0..2 {
        protect_table(&mut tx, "orders", LOGIN)
            .await
            .map_err(err("protect orders"))?;
    }
    tx.commit().await.map_err(err("commit"))
}
