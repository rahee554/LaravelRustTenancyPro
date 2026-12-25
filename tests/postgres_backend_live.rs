//! PostgreSQL alone, with nothing of the application's own: two tenants are created, migrated,
//! seeded and served over HTTP, kept apart, one is suspended and both are dropped (ADR-0015).
//!
//! `TENANCY_PG_URL=postgres://user:password@host:port/postgres?sslmode=disable`
//! `cargo test --features postgres --test postgres_backend_live -- --ignored --test-threads=1`
//!
//! It uses the scratch objects of `postgres_admin_live.rs`, so the two must not run at once.

#![cfg(feature = "postgres")]

#[allow(dead_code)]
#[path = "postgres_admin/app.rs"]
mod admin_app;
#[allow(dead_code)]
#[path = "postgres_canary/support.rs"]
mod support;

use std::sync::{Arc, LazyLock};

use laravel::config::database::ConnectionConfig;
use laravel::container::Registrar;
use laravel::db;
use laravel::testing::MakesConsoleRequests as _;
use laravel::testing::MakesHttpRequests;
use laravel_rust_tenancy_pro::backend::TenancyBackend;
use laravel_rust_tenancy_pro::config::TenancyConfig;
use laravel_rust_tenancy_pro::middleware::{InitializeTenancy, TenantEngine};
use laravel_rust_tenancy_pro::ops::admin::{TenantAdmin, create_tenant, drop_tenant};
use laravel_rust_tenancy_pro::plan::Target;
use laravel_rust_tenancy_pro::postgres::{
    PostgresAdminSettings, PostgresConnectionSettings, PostgresTenancy,
};
use laravel_rust_tenancy_pro::secret::Secret;
use laravel_rust_tenancy_pro::seeding::{SeedFuture, SeederFn};
use laravel_rust_tenancy_pro::{
    BackendError, ConnectionSettings, ModuleCatalog, ModuleMigrations, ModuleSeeders, PoolBudget,
    PoolLimits, ResolverKind, SeedTarget, TenantConnection, TenantId, TenantRegistry, build,
};

use admin_app::{CENTRAL, CENTRAL_DB, PREFIX, SETUP, core_migrations, prepare, reset, typed};
use support::{Server, check, connection, run, skip, url};

const ADMIN: &str = "tp_pa_admin";

/// Shared with the test, which forgets a tenant after suspending it.
static REGISTRY: LazyLock<TenantRegistry> =
    LazyLock::new(|| TenantRegistry::new(TenancyConfig::default().registry_config()));

fn timeouts() -> ConnectionSettings {
    ConnectionSettings {
        acquire_timeout: std::time::Duration::from_secs(10).into(),
        idle_timeout: std::time::Duration::from_secs(30).into(),
    }
}

/// Each tenant's row says which database it was written in.
fn seeder() -> SeederFn {
    Arc::new(|target: SeedTarget| -> SeedFuture {
        Box::pin(async move {
            let failed = |_| BackendError::new("the test seeder failed");
            db::connection(target.connection())
                .map_err(failed)?
                .query("INSERT INTO canary (id, note) VALUES (1, current_database())")
                .statement()
                .await
                .map_err(failed)?;
            Ok(())
        })
    })
}

async fn whoami() -> laravel::Result<String> {
    let tenant = db::connection(&db::manager().default_connection_name())?;
    let database = tenant
        .query("SELECT current_database()::text")
        .scalar::<String>()
        .await?
        .unwrap_or_default();
    let note = tenant
        .query("SELECT note::text FROM canary WHERE id = 1")
        .scalar::<String>()
        .await?
        .unwrap_or_default();
    Ok(format!("{database}|{note}"))
}

fn create() -> laravel::Application {
    let server = url().and_then(|url| Server::parse(&url).ok());
    let mut tenants = PostgresConnectionSettings::new(timeouts());
    if let Some(server) = &server {
        tenants = tenants.with_ssl_mode(server.ssl_mode);
    }
    // Everything the application gives: settings, catalog, migrations and seeders.
    let settings = PostgresAdminSettings::new(CENTRAL, CENTRAL_DB, ADMIN, tenants)
        .with_database_prefix(PREFIX);
    let stack = Arc::new(
        PostgresTenancy::new(
            settings,
            ModuleCatalog::new([]).expect("core only"),
            ModuleMigrations::new().register("core", core_migrations),
        )
        .with_seeders(ModuleSeeders::new().register("core", seeder())),
    );
    let live = server.is_some();
    let registered = stack.clone();
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let Some(server) = &server else { return };
            let Some(options) = typed(server, false) else {
                return;
            };
            let c = &mut config.database.connections;
            let setup = server.url_for(&server.database);
            c.insert(SETUP.into(), ConnectionConfig::new(setup));
            let central = server.url_for(CENTRAL_DB);
            c.insert(CENTRAL.into(), ConnectionConfig::new(central));
            c.insert(ADMIN.into(), ConnectionConfig::postgres(options));
            config.database.default = CENTRAL.into();
        })
        .with_services(move |app: &mut Registrar| {
            if !live {
                return;
            }
            app.instance(TenantEngine::postgres(tenants));
            laravel_rust_tenancy_pro::commands::register(app);
            registered.register(app).expect("one stack");
        })
        .with_middleware(|middleware, _| {
            middleware.trust_hosts(["*.example.test"]);
        })
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                let resolver = InitializeTenancy::new(
                    build(ResolverKind::Domain, ""),
                    stack.backend(),
                    stack.loader(),
                    "X-Tenant-Id",
                )
                .with_registry(REGISTRY.clone());
                let limits = PoolLimits::new(2, 20, 10).expect("limits");
                let tenancy = TenantConnection::new(PoolBudget::new(limits), timeouts())
                    .with_engine(TenantEngine::postgres(tenants));
                route
                    .get("/whoami", whoami)
                    .middleware(resolver)
                    .middleware(tenancy);
            });
        })
        .create()
}

async fn get(app: &laravel::Application, name: &str) -> (u16, String) {
    let host = format!("{name}.example.test");
    let response = app.get("/whoami").header("host", host.as_str()).await;
    (response.status().as_u16(), response.text())
}

async fn command(app: &laravel::Application, line: String) {
    app.command(&line).await.assert_successful();
}

async fn path(app: &laravel::Application) -> Result<(), String> {
    let revoke = format!("REVOKE CONNECT, TEMPORARY ON DATABASE {CENTRAL_DB} FROM PUBLIC");
    run(&connection(SETUP)?, &revoke).await?;
    let admin = laravel::resolve::<dyn TenantAdmin>()
        .await
        .map_err(|e| format!("resolving the admin: {e}"))?;
    let backend = laravel::resolve::<dyn TenancyBackend>()
        .await
        .map_err(|e| format!("resolving the backend: {e}"))?;
    for name in ["a", "b"] {
        let database = format!("{PREFIX}{name}");
        let domain = format!("{name}.example.test");
        create_tenant(
            &*admin,
            name,
            &domain,
            &database,
            None,
            None,
            Secret::new(""),
        )
        .await
        .map_err(|e| format!("create {name}: {e}"))?;
        let target = Target::Tenant(name.to_owned());
        let expected = backend
            .expected_migrations(&target)
            .await
            .map_err(|e| e.to_string())?;
        let recorded = backend
            .recorded_migrations(&target)
            .await
            .map_err(|e| e.to_string())?;
        check(!expected.is_empty(), "no tenant migration is expected")?;
        check(
            expected == recorded,
            "the create did not migrate the tenant",
        )?;
        command(app, format!("tenant:migrate --domain={domain}")).await;
        check(
            get(app, name).await.0 == 404,
            "an inactive tenant was served",
        )?;
        command(app, format!("tenant:activate {name}")).await;
        command(app, format!("tenant:seed --domain={domain} --module=core")).await;
        let pending = backend
            .pending_seeders(&target)
            .await
            .map_err(|e| e.to_string())?;
        check(pending.is_empty(), "the seeder is still pending")?;
    }
    for name in ["a", "b", "a"] {
        REGISTRY.invalidate_tenant(&TenantId::new(name).map_err(|e| e.to_string())?);
        let database = format!("{PREFIX}{name}");
        let answer = get(app, name).await;
        check(
            answer == (200, format!("{database}|{database}")),
            &format!("{name} was answered {answer:?}"),
        )?;
    }
    check(
        get(app, "nobody").await.0 == 404,
        "an unknown host was served",
    )?;
    command(app, "tenant:suspend a".to_owned()).await;
    REGISTRY.invalidate_tenant(&TenantId::new("a").map_err(|e| e.to_string())?);
    check(
        get(app, "a").await.0 == 404,
        "a suspended tenant was served",
    )?;
    check(get(app, "b").await.0 == 200, "the other tenant stopped")?;
    command(app, "tenant:suspend b".to_owned()).await;
    for name in ["a", "b"] {
        drop_tenant(&*admin, name, Some(name))
            .await
            .map_err(|e| format!("drop {name}: {e}"))?;
    }
    let left = format!("SELECT count(*) FROM pg_database WHERE datname LIKE '{PREFIX}%'");
    let left = support::number(&connection(SETUP)?, &left).await?;
    check(left == 0, "a tenant database is left")
}

#[laravel::test(app = create)]
#[ignore = "needs a live PostgreSQL 13+ server: set TENANCY_PG_URL"]
async fn a_postgres_only_application_creates_serves_and_drops_tenants(app: laravel::Application) {
    let Some(url) = url() else {
        skip("a_postgres_only_application_creates_serves_and_drops_tenants");
        return;
    };
    let server = Server::parse(&url).unwrap_or_else(|e| panic!("{e}"));
    reset().await;
    let outcome = match prepare(&server, false).await {
        Ok(()) => path(&app).await,
        Err(e) => Err(e),
    };
    reset().await;
    if let Err(e) = outcome {
        panic!("{e}");
    }
}
