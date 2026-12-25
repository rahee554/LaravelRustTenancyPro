//! FEAT-004-F3: the central migrations run on a live MySQL server, and a second run is a no-op.
//!
//! Needs a disposable server: `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database
//! cargo test --features mysql --test central_migrations_live -- --ignored`. It makes and drops the
//! scratch database `tp_f3_central` on that server.

#![cfg(feature = "mysql")]

use laravel::config::database::ConnectionConfig;
use laravel::db::AssertSqlSafe;
use laravel::db::Migrations;
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::migrations::central_migrations;

const URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";
const SCRATCH: &str = "tp_f3_central";

fn live_app() -> laravel::Application {
    let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
    let (server, _) = url.rsplit_once('/').expect("a URL that names a database");
    let scratch = format!("{server}/{SCRATCH}");
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let connections = &mut config.database.connections;
            connections.insert("mysql".into(), ConnectionConfig::new(scratch.clone()));
            connections.insert("f3_setup".into(), ConnectionConfig::new(url.clone()));
            config.database.default = "mysql".into();
        })
        .create()
}

#[laravel::test(app = live_app)]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn central_migrations_run_once_and_a_second_run_is_a_no_op() {
    let setup = laravel::db::connection("f3_setup").unwrap();
    for sql in [
        format!("DROP DATABASE IF EXISTS {SCRATCH}"),
        format!("CREATE DATABASE {SCRATCH}"),
    ] {
        setup.query(AssertSqlSafe(sql)).statement().await.unwrap();
    }
    let central = laravel::db::connection("mysql").unwrap();
    let mut set = Migrations::default();
    set.add(central_migrations());
    let migrator = Migrator {
        connection: central.clone(),
        migrations: &set,
    };
    let first = migrator.migrate(|_| {}).await.unwrap();
    assert_eq!(
        first, 10,
        "one migration per file in src/database/migrations"
    );
    for table in ["tenants", "domains", "tenant_deletions", "tenant_rollouts"] {
        let count = central
            .query("SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?")
            .bind(SCRATCH)
            .bind(table)
            .scalar::<i64>()
            .await
            .unwrap();
        assert_eq!(count, Some(1), "{table} table exists");
    }
    assert_eq!(
        migrator.migrate(|_| {}).await.unwrap(),
        0,
        "second run is a no-op"
    );
    let drop = format!("DROP DATABASE IF EXISTS {SCRATCH}");
    setup.query(AssertSqlSafe(drop)).statement().await.unwrap();
}
