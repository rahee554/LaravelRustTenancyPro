//! Live MySQL 8 or MariaDB: a pre-created database is built, claimed by `tenant:create`, and the
//! pool is emptied again.
//!
//! Needs `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database` (an account that may
//! create databases) and runs with
//! `cargo test --features mysql --test pending_live -- --ignored --test-threads=1`.
//! It makes and drops the database `tp_pending_central`. Use a throw-away server: a failed run can
//! leave a `tenant_pool_*` database.

#![cfg(feature = "mysql")]

use std::time::Duration;

use laravel::config::database::ConnectionConfig;
use laravel::container::Registrar;
use laravel::db::{AssertSqlSafe, Migrations};
use laravel::testing::MakesConsoleRequests;
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::migrations::central_migrations;
use laravel_rust_tenancy_pro::mysql::{MysqlSettings, MysqlTenancy, ServerDefaults};
use laravel_rust_tenancy_pro::seeding::ModuleSeeders;
use laravel_rust_tenancy_pro::{CORE, ConnectionSettings, ModuleCatalog, ModuleMigrations, Secret};

laravel::db::migrations!(fn core_migrations = "tests/fixtures/tenant_migrations");

const URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";
const CENTRAL: &str = "tp_pending_central";

fn live_app() -> laravel::Application {
    let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
    let shape = "mysql://user:password@host:port/database";
    let (_, rest) = url.split_once("://").expect(shape);
    let (login, address) = rest.rsplit_once('@').expect(shape);
    let (username, password) = login.split_once(':').expect(shape);
    let (host, _) = address.split_once('/').expect(shape);
    let server = ServerDefaults {
        host: host.to_owned(),
        username: username.to_owned(),
        password: Secret::new(password),
    };
    let timeouts = ConnectionSettings {
        acquire_timeout: Duration::from_secs(10).into(),
        idle_timeout: Duration::from_secs(30).into(),
    };
    let settings = MysqlSettings::new("central", CENTRAL, server, timeouts)
        .expect("valid settings")
        .with_admin_connection("setup");
    let stack = MysqlTenancy::new(
        settings,
        ModuleCatalog::new([]).expect("core only"),
        ModuleMigrations::new().register(CORE, core_migrations),
        ModuleSeeders::new(),
    );
    let (base, _) = url.rsplit_once('/').expect(shape);
    let central = format!("{base}/{CENTRAL}");
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let connections = &mut config.database.connections;
            connections.insert("setup".into(), ConnectionConfig::new(url.clone()));
            connections.insert("central".into(), ConnectionConfig::new(central.clone()));
            config.database.default = "central".into();
        })
        .with_services(move |app: &mut Registrar| {
            laravel_rust_tenancy_pro::commands::register(app);
            stack.register(app);
        })
        .create()
}

#[laravel::test]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn a_pre_created_database_becomes_a_tenant_and_the_pool_empties() {
    let app = live_app();
    app.scope(async || {
        let setup = laravel::db::connection("setup").unwrap();
        for sql in [
            format!("DROP DATABASE IF EXISTS {CENTRAL}"),
            format!("CREATE DATABASE {CENTRAL}"),
        ] {
            setup.query(AssertSqlSafe(sql)).statement().await.unwrap();
        }
        let mut set = Migrations::default();
        set.add(central_migrations());
        let migrator = Migrator {
            connection: laravel::db::connection("central").unwrap(),
            migrations: &set,
        };
        migrator.migrate(|_| {}).await.unwrap();
    })
    .await;

    app.command("tenant:pending-create --count=2")
        .await
        .assert_successful()
        .assert_output_contains("Ready: 2");
    app.command("tenant:create acme --domain=acme.example.com")
        .await
        .assert_successful()
        .assert_output_contains("(pre-created)");
    app.command("tenant:pending-clear --confirm=pending")
        .await
        .assert_successful()
        .assert_output_contains("Removed 1 database(s).");
    app.command("tenant:drop acme --confirm=acme --now --no-backup")
        .await
        .assert_successful();

    app.scope(async || {
        let setup = laravel::db::connection("setup").unwrap();
        let drop = format!("DROP DATABASE IF EXISTS {CENTRAL}");
        setup.query(AssertSqlSafe(drop)).statement().await.unwrap();
    })
    .await;
}
