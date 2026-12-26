//! TEST-001: real MySQL integration on a disposable server.
//!
//! Needs `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database` and runs with
//! `cargo test --features mysql --test mysql_integration -- --ignored --test-threads=1`.
//! It makes and drops the scratch databases `tp_t001_central`, `tp_t001_a` and `tp_t001_b`
//! (dropped at the end, even when an assertion fails). Removing the server container is not done
//! here: the operator runs `docker compose down -v` after the live tests.

#![cfg(feature = "mysql")]

use laravel::config::database::ConnectionConfig;
use laravel::db::{AssertSqlSafe, Migrations};
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::migrations::central_migrations;

laravel::db::migrations!(fn tenant_migrations = "tests/fixtures/tenant_migrations");

const URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";
const DBS: [&str; 3] = ["tp_t001_central", "tp_t001_a", "tp_t001_b"];

fn live_app() -> laravel::Application {
    let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
    let (server, _) = url.rsplit_once('/').expect("a URL that names a database");
    let server = server.to_string();
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let c = &mut config.database.connections;
            c.insert("setup".into(), ConnectionConfig::new(url.clone()));
            for (name, db) in [
                ("central", DBS[0]),
                ("tenant_a", DBS[1]),
                ("tenant_b", DBS[2]),
            ] {
                c.insert(name.into(), ConnectionConfig::new(format!("{server}/{db}")));
            }
            config.database.default = "central".into();
        })
        .create()
}

async fn reset() {
    let setup = laravel::db::connection("setup").unwrap();
    for db in DBS {
        setup
            .query(AssertSqlSafe(format!("DROP DATABASE IF EXISTS {db}")))
            .statement()
            .await
            .unwrap();
    }
}

async fn scenario() -> Result<(), String> {
    let setup = laravel::db::connection("setup").map_err(|e| e.to_string())?;
    for db in DBS {
        setup
            .query(AssertSqlSafe(format!("CREATE DATABASE {db}")))
            .statement()
            .await
            .map_err(|e| e.to_string())?;
    }
    let central = laravel::db::connection("central").map_err(|e| e.to_string())?;
    let mut set = Migrations::default();
    set.add(central_migrations());
    let m = Migrator {
        connection: central.clone(),
        migrations: &set,
    };
    check(
        m.migrate(|_| {}).await.map_err(|e| e.to_string())? == 12,
        "twelve central migrations",
    )?;
    check(
        m.migrate(|_| {}).await.map_err(|e| e.to_string())? == 0,
        "central second run is a no-op",
    )?;

    let mut tset = Migrations::default();
    tset.add(tenant_migrations());
    let mut conns = Vec::new();
    for name in ["tenant_a", "tenant_b"] {
        let conn = laravel::db::connection(name).map_err(|e| e.to_string())?;
        let tm = Migrator {
            connection: conn.clone(),
            migrations: &tset,
        };
        check(
            tm.migrate(|_| {}).await.map_err(|e| e.to_string())? == 1,
            &format!("{name}: pending run once"),
        )?;
        check(
            tm.migrate(|_| {}).await.map_err(|e| e.to_string())? == 0,
            &format!("{name}: second run is a no-op"),
        )?;
        conns.push(conn);
    }
    let (a, b) = (&conns[0], &conns[1]);
    a.query("INSERT INTO canary (id, note) VALUES (1, 'tenant-a-canary')")
        .statement()
        .await
        .map_err(|e| e.to_string())?;
    let in_a = a
        .query("SELECT COUNT(*) FROM canary WHERE note = 'tenant-a-canary'")
        .scalar::<i64>()
        .await
        .map_err(|e| e.to_string())?;
    check(in_a == Some(1), "mismatch")?;
    let in_b = b
        .query("SELECT COUNT(*) FROM canary WHERE note = 'tenant-a-canary'")
        .scalar::<i64>()
        .await
        .map_err(|e| e.to_string())?;
    check(
        in_b == Some(0),
        "tenant A canary is invisible from tenant B",
    )?;
    let db_b = b
        .query("SELECT DATABASE()")
        .scalar::<String>()
        .await
        .map_err(|e| e.to_string())?;
    check(db_b.as_deref() == Some(DBS[2]), "mismatch")?;
    Ok(())
}

fn check(ok: bool, what: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(what.to_string()) }
}

#[laravel::test(app = live_app)]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn two_tenant_databases_are_isolated_and_migrate_once() {
    reset().await;
    let outcome = scenario().await;
    reset().await;
    outcome.unwrap();
}
