//! docs/AGENT-SETUP.md steps 6 to 10 against a live server, with the documented wiring: the central
//! migrations, two tenants from `tenant:create` to `tenant:drop`, one with a module the other does
//! not have, and requests on their domains.
//!
//! Needs a disposable MySQL or MariaDB server and a login that may create databases:
//! `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database cargo test --features mysql
//! --test agent_setup_wiring -- --ignored`. Use `mariadb://` for a MariaDB server. It makes and drops the databases in [`DBS`].

use std::sync::Arc;

use laravel::Application;
use laravel::config::Env;
use laravel::config::database::ConnectionConfig;
use laravel::db::{AssertSqlSafe, Connection};
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests};
use laravel_rust_tenancy_pro::config::TenancyConfig;
use laravel_rust_tenancy_pro::mysql::{MysqlSettings, MysqlTenancy, ServerDefaults};
use laravel_rust_tenancy_pro::seeding::{ModuleSeeders, SeedTarget};
use laravel_rust_tenancy_pro::{
    CORE, ConnectionSettings, ModuleCatalog, ModuleMigrations, ModuleSpec, Secret, TenantEngine,
};

use super::tenancy;

const URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";
const CENTRAL: &str = "tp_setup_central";
const ACME: &str = "tp_setup_acme";
const GLOBEX: &str = "tp_setup_globex";
const DBS: [&str; 3] = [CENTRAL, ACME, GLOBEX];

fn url() -> String {
    std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"))
}

/// `mysql` or `mariadb`, as the server URL says.
fn scheme() -> String {
    let url = url();
    let (scheme, _) = url.split_once("://").expect("a URL with a scheme");
    scheme.to_owned()
}

/// The parts of the server URL: `user`, `password`, `host[:port]`.
fn server() -> (String, String, String) {
    let url = url();
    let (_, rest) = url.split_once("://").expect("a URL with a scheme");
    let (login, target) = rest.rsplit_once('@').expect("user:password@host/database");
    let (user, password) = login.split_once(':').expect("a user and a password");
    let (host, _) = target.split_once('/').expect("host/database");
    (user.to_owned(), password.to_owned(), host.to_owned())
}

/// The central connection `mysql`, as step 3 configures it, and `setup` for the scratch databases.
fn configure(
    app: laravel::foundation::ApplicationBuilder,
) -> laravel::foundation::ApplicationBuilder {
    let (user, password, host) = server();
    app.for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_config(move |config, _| {
            let login = format!("{}://{user}:{password}@{host}", scheme());
            let connections = &mut config.database.connections;
            let central = ConnectionConfig::new(format!("{login}/{CENTRAL}"));
            connections.insert("mysql".into(), central);
            let setup = ConnectionConfig::new(url());
            connections.insert("setup".into(), setup);
            config.database.default = "mysql".into();
        })
}

fn documented_app() -> Application {
    let (user, password, host) = server();
    let database_url = url();
    let env: Env = [
        ("DATABASE_URL", database_url.as_str()),
        ("CENTRAL_DB_NAME", CENTRAL),
        ("TENANT_DB_HOST", &host),
        ("TENANT_DB_USERNAME", &user),
        ("TENANT_DB_PASSWORD", &password),
        ("CENTRAL_DOMAIN", "central.test"),
        ("DB_CONNECTION", "mysql"),
        // The test asks for a tenant before and after activating it; a cached record would hide that.
        ("TENANCY_PRO_CACHE_TTL", "0"),
    ]
    .into_iter()
    .collect();
    let wiring = tenancy::Wiring::from_env(&env).expect("complete settings are accepted");
    let (http, services, routes) = (wiring.clone(), wiring.clone(), wiring);
    configure(Application::configure())
        .with_providers(move |providers| {
            providers.add(http.provider());
        })
        .with_services(move |app| services.register(app))
        .with_routing(move |routing, _config| {
            routing.web(routes.web_routes());
            routing.routes(routes.central_routes());
        })
        .create()
}

/// Writes one row per run, so a second run of the seeder shows.
fn seed_items(target: SeedTarget) -> laravel_rust_tenancy_pro::seeding::SeedFuture {
    Box::pin(async move {
        let failed = |e: laravel::Error| {
            laravel_rust_tenancy_pro::backend::BackendError::new(format!("seeding failed: {e}"))
        };
        laravel::db::connection(target.connection())
            .map_err(failed)?
            .query("INSERT INTO items (id, name) SELECT COUNT(*) + 1, 'seeded' FROM items")
            .statement()
            .await
            .map_err(failed)?;
        Ok(())
    })
}

/// The same stack with a seeder for `inventory`.
fn seeding_app() -> Application {
    let (username, password, host) = server();
    let settings = MysqlSettings::new(
        "mysql",
        CENTRAL,
        ServerDefaults {
            host,
            username,
            password: Secret::new(password),
        },
        ConnectionSettings::from_config(&TenancyConfig::default()),
    )
    .unwrap();
    let stack = MysqlTenancy::new(
        settings,
        ModuleCatalog::new([ModuleSpec::new("inventory").unwrap()]).unwrap(),
        ModuleMigrations::new()
            .register(CORE, tenancy::core_migrations)
            .register("inventory", tenancy::inventory_migrations),
        ModuleSeeders::new().register("inventory", Arc::new(seed_items)),
    );
    configure(Application::configure())
        .with_providers(|providers| {
            providers.add(laravel_rust_tenancy_pro::TenancyServiceProvider::new());
        })
        .with_services(move |app| {
            stack.register(app);
            app.instance(match scheme().as_str() {
                "mariadb" => TenantEngine::MariaDb,
                _ => TenantEngine::MySql,
            });
        })
        .create()
}

async fn count(conn: &Connection, sql: &str) -> i64 {
    let query = conn.query(AssertSqlSafe(sql.to_owned()));
    query.scalar::<i64>().await.unwrap().unwrap()
}

/// How many of `tables` database `name` has.
async fn tables(setup: &Connection, name: &str) -> i64 {
    let sql = format!(
        "SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA = '{name}' AND \
         TABLE_NAME IN ('canary', 'items')"
    );
    count(setup, &sql).await
}

async fn recreate_central(setup: &Connection) {
    drop_all(setup).await;
    let create = AssertSqlSafe(format!("CREATE DATABASE {CENTRAL}"));
    setup.query(create).statement().await.unwrap();
}

async fn drop_all(setup: &Connection) {
    for db in DBS {
        let drop = AssertSqlSafe(format!("DROP DATABASE IF EXISTS {db}"));
        setup.query(drop).statement().await.unwrap();
    }
}

/// Runs a command that must succeed and returns what it printed.
async fn ok(app: &Application, command: &str) -> String {
    let result = app.command(command).await;
    result.assert_successful();
    result.output().to_owned()
}

/// The status `/orders` answers with on `host`.
async fn answers(app: &Application, host: &str, status: u16) {
    let response = app.get("/orders").header("host", host).await;
    response.assert_status(status);
}

async fn create_and_migrate(app: &Application, setup: &Connection) {
    // Without `--database` the command would use the default connection, which tenancy refuses.
    app.command("migrate").await.assert_failed();
    ok(app, "migrate --database=mysql").await;
    for (id, db) in [("acme", ACME), ("globex", GLOBEX)] {
        let create = format!("tenant:create {id} --domain={id}.tenants.test --database={db}");
        ok(app, &create).await;
    }
    // Created inactive, so it is not served yet.
    answers(app, "acme.tenants.test", 404).await;
    // The central host is no tenant's domain.
    let taken = "tenant:create evil --domain=central.test --database=tp_setup_evil";
    app.command(taken).await.assert_failed();

    ok(app, "tenant:activate acme").await;
    ok(app, "tenant:activate globex").await;
    ok(app, "tenant:module:enable acme inventory").await;

    let dry = ok(app, "tenant:migrate --domain=acme.tenants.test --dry-run").await;
    assert!(dry.contains("create_items_table"), "{dry}");
    let before = (tables(setup, ACME).await, tables(setup, GLOBEX).await);
    for id in ["acme", "globex"] {
        ok(app, &format!("tenant:migrate --domain={id}.tenants.test")).await;
        let again = ok(app, &format!("tenant:migrate --domain={id}.tenants.test")).await;
        assert!(again.contains("Pending before: none"), "{again}");
    }
    let after = (tables(setup, ACME).await, tables(setup, GLOBEX).await);
    // `tenant:create` ran the core set; only acme has the inventory module.
    assert_eq!((before, after), ((1, 1), (2, 1)));
}

async fn serve_and_drop(app: &Application, setup: &Connection) {
    for host in ["acme.tenants.test", "globex.tenants.test"] {
        answers(app, host, 200).await;
    }
    answers(app, "nobody.tenants.test", 404).await;
    answers(app, "central.test", 404).await;

    ok(app, "tenancy:check --domain=acme.tenants.test").await;
    ok(app, "tenant:migrate-status acme").await;
    ok(app, "tenant:module:disable acme inventory").await;
    assert_eq!(tables(setup, ACME).await, 2, "disabling keeps the tables");

    let active = "tenant:drop globex --confirm=globex --now --no-backup";
    app.command(active).await.assert_failed();
    ok(app, "tenant:suspend globex").await;
    ok(app, active).await;
    assert_eq!(tables(setup, GLOBEX).await, 0);
    assert_eq!(
        tables(setup, ACME).await,
        2,
        "the other tenant is untouched"
    );
    let list = ok(app, "tenant:list").await;
    assert!(list.contains("acme") && !list.contains("globex"), "{list}");
}

/// One test, so the two applications use the scratch databases one after the other.
#[laravel::test]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn the_documented_setup_runs_from_an_empty_server_to_a_dropped_tenant() {
    let seeding = seeding_app();
    let app = documented_app();
    app.boot().await.expect("the application boots");
    let setup = app
        .scope(async || laravel::db::connection("setup").unwrap())
        .await;
    recreate_central(&setup).await;
    create_and_migrate(&app, &setup).await;

    let seed = "tenant:seed --domain=acme.tenants.test --module=inventory";
    assert!(ok(&seeding, seed).await.contains("Seeded: inventory"));
    let again = ok(&seeding, seed).await;
    assert!(again.contains("Already seeded: inventory"), "{again}");
    let rows = format!("SELECT COUNT(*) FROM {ACME}.items");
    assert_eq!(count(&setup, &rows).await, 1);
    let other = "tenant:seed --domain=globex.tenants.test --module=inventory";
    seeding.command(other).await.assert_failed();

    serve_and_drop(&app, &setup).await;
    drop_all(&setup).await;
}
