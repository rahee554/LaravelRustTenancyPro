//! PARITY-ROLLING-001 on a disposable MySQL or MariaDB server: `tenant:rollout` migrates real tenant
//! databases through `MysqlBackend`. A canary that fails leaves the others without a table, and a
//! retry finishes the rollout.
//!
//! Needs `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database` (`mariadb://` for
//! MariaDB), and runs with `cargo test --features mysql --test rolling_live -- --ignored`. It makes
//! and drops the scratch databases in [`DBS`].
#![cfg(feature = "mysql")]

use std::time::Duration;

use laravel::config::database::ConnectionConfig;
use laravel::container::Registrar;
use laravel::db::AssertSqlSafe;
use laravel::testing::MakesConsoleRequests;
use laravel_rust_tenancy_pro::mysql::{MysqlSettings, MysqlTenancy, ServerDefaults};
use laravel_rust_tenancy_pro::seeding::ModuleSeeders;
use laravel_rust_tenancy_pro::{CORE, ConnectionSettings, ModuleCatalog, ModuleMigrations, Secret};

laravel::db::migrations!(fn tenant_migrations = "tests/fixtures/tenant_migrations");

const URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";
const CENTRAL: &str = "tp_roll_central";
const DBS: [&str; 4] = [CENTRAL, "tp_roll_a", "tp_roll_b", "tp_roll_c"];

fn live_app() -> laravel::Application {
    let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
    let (server, _) = url.rsplit_once('/').expect("a URL that names a database");
    let (_, login) = server.split_once("://").expect("a URL with a scheme");
    let (login, host) = login.rsplit_once('@').expect("user:password@host");
    let (user, password) = login.split_once(':').unwrap_or((login, ""));
    let defaults = ServerDefaults {
        host: host.to_owned(),
        username: user.to_owned(),
        password: Secret::new(password),
    };
    let timeouts = ConnectionSettings {
        acquire_timeout: Duration::from_secs(5).into(),
        idle_timeout: Duration::from_secs(60).into(),
    };
    let settings = MysqlSettings::new("central", CENTRAL, defaults, timeouts)
        .expect("valid settings")
        .with_admin_connection("setup");
    let stack = MysqlTenancy::new(
        settings,
        ModuleCatalog::new([]).expect("core only"),
        ModuleMigrations::new().register(CORE, tenant_migrations),
        ModuleSeeders::new(),
    );
    let central = format!("{server}/{CENTRAL}");
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let c = &mut config.database.connections;
            c.insert("setup".into(), ConnectionConfig::new(url.clone()));
            c.insert("central".into(), ConnectionConfig::new(central.clone()));
            config.database.default = "central".into();
        })
        .with_services(move |app: &mut Registrar| {
            laravel_rust_tenancy_pro::migrations::register(app);
            laravel_rust_tenancy_pro::commands::register(app);
            stack.register(app);
        })
        .create()
}

async fn run(connection: &str, sql: String) {
    let conn = laravel::db::connection(connection).unwrap();
    conn.query(AssertSqlSafe(sql)).statement().await.unwrap();
}

/// Which of the tenant databases have the table of the tenant migration.
async fn migrated() -> Vec<String> {
    let rows = laravel::db::connection("setup")
        .unwrap()
        .query(
            "SELECT TABLE_SCHEMA AS name FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA LIKE 'tp\\_roll\\_%' AND TABLE_NAME = 'canary' ORDER BY 1",
        )
        .select()
        .await
        .unwrap();
    rows.iter()
        .map(|row| row.try_get::<String>("name").unwrap())
        .collect()
}

async fn drop_all() {
    for db in DBS {
        run("setup", format!("DROP DATABASE IF EXISTS {db}")).await;
    }
}

#[laravel::test]
#[ignore = "needs live MySQL or MariaDB: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn a_rollout_migrates_real_tenant_databases_and_a_failed_canary_stops_it() {
    let app = live_app();
    app.scope(async || {
        drop_all().await;
        for db in DBS {
            run("setup", format!("CREATE DATABASE {db}")).await;
        }
        // The canary's migration cannot create a table that is there already.
        let blocker = "CREATE TABLE tp_roll_a.canary (id INT PRIMARY KEY)";
        run("setup", blocker.to_owned()).await;
    })
    .await;
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.scope(async || {
        for id in ["a", "b", "c"] {
            let row = format!(
                "INSERT INTO tenants (id, status, `database`, database_mode) \
                 VALUES ('{id}', 'active', 'tp_roll_{id}', 'dedicated')"
            );
            run("central", row).await;
        }
    })
    .await;

    app.command("tenant:rollout start --batch=2")
        .await
        .assert_exit_code(1)
        .assert_output_contains("a (canary): failed: stopped at migration")
        .assert_output_contains("2 waiting");
    assert_eq!(app.scope(migrated).await, ["tp_roll_a"], "only the blocker");

    app.scope(async || run("setup", "DROP TABLE tp_roll_a.canary".to_owned()).await)
        .await;
    app.command("tenant:rollout retry")
        .await
        .assert_successful()
        .assert_output_contains("3 done, 0 failed");
    let all = ["tp_roll_a", "tp_roll_b", "tp_roll_c"];
    assert_eq!(app.scope(migrated).await, all);
    app.scope(drop_all).await;
}
