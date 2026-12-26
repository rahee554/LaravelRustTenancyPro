//! The suite on real servers. Scratch servers only: each test makes a database `tp_cache_<run>`,
//! or keys under a prefix `tp_cache_<run>_`, and removes just that.
//!
//! ```text
//! REDIS_URL=redis://127.0.0.1:6379 TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host/db \
//!   TENANCY_PG_URL=postgres://user:password@host/db \
//!   cargo test --all-features --lib cache::isolated::tests::live -- --ignored
//! ```

#[cfg(any(feature = "mysql", feature = "postgres", feature = "sqlite"))]
use laravel::db;

#[cfg(any(feature = "mysql", feature = "postgres", feature = "redis"))]
use super::*;

/// The tables of `laravel::cache::tables!()`.
#[cfg(any(feature = "mysql", feature = "postgres", feature = "sqlite"))]
pub(super) async fn create_tables(connection: &str) {
    let connection = db::connection(connection).unwrap();
    connection
        .schema()
        .create("cache", |table| {
            table.string("key").primary();
            table.medium_text("value");
            table.timestamp("expiration").index();
        })
        .await
        .unwrap();
    connection
        .schema()
        .create("cache_locks", |table| {
            table.string("key").primary();
            table.string("owner");
            table.timestamp("expiration").index();
        })
        .await
        .unwrap();
}

#[cfg(any(feature = "mysql", feature = "postgres", feature = "redis"))]
fn run() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    format!(
        "{}_{}",
        std::process::id(),
        now.unwrap().as_millis() % 1_000_000
    )
}

/// Runs the suite in a database of its own on the server of the variable `variable`.
#[cfg(any(feature = "mysql", feature = "postgres"))]
async fn on_server(variable: &str) {
    use laravel::config::database::ConnectionConfig;

    let url = std::env::var(variable).unwrap_or_else(|_| panic!("set {variable}"));
    let (address, options) = url.split_once('?').unwrap_or((&url, ""));
    let (server, _) = address.rsplit_once('/').expect("a url with a database");
    let run = run();
    let name = format!("tp_cache_{run}");
    let own = format!("{server}/{name}?{options}");
    let app = builder("database", move |config| {
        let connections = &mut config.database.connections;
        connections.insert("server".into(), ConnectionConfig::new(url));
        connections.insert("central".into(), ConnectionConfig::new(own));
        config.database.default = "central".into();
    })
    .create();
    app.scope(async move || {
        let on_server = async |sql: String| {
            let server = db::connection("server").unwrap();
            server.query(db::AssertSqlSafe(sql)).statement().await
        };
        on_server(format!("CREATE DATABASE {name}")).await.unwrap();
        let checks = async {
            create_tables("central").await;
            suite::all(&run.replace('_', "-")).await;
        };
        let checks = std::panic::AssertUnwindSafe(checks);
        let result = futures_util::FutureExt::catch_unwind(checks).await;
        db::manager().purge("central");
        let force = if variable.contains("PG") {
            " WITH (FORCE)"
        } else {
            ""
        };
        on_server(format!("DROP DATABASE {name}{force}"))
            .await
            .unwrap();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    })
    .await;
}

#[cfg(feature = "mysql")]
#[laravel::test]
#[ignore = "needs live MySQL or MariaDB: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn every_check_of_the_suite_holds_on_mysql() {
    on_server("TENANCY_PRO_TEST_MYSQL_URL").await;
}

#[cfg(feature = "postgres")]
#[laravel::test]
#[ignore = "needs live PostgreSQL: set TENANCY_PG_URL"]
async fn every_check_of_the_suite_holds_on_postgres() {
    on_server("TENANCY_PG_URL").await;
}

#[cfg(feature = "redis")]
#[laravel::test]
#[ignore = "needs a live Redis server: set REDIS_URL"]
async fn every_check_of_the_suite_holds_on_redis() {
    use laravel::redis::{Commands as _, client};

    let url = std::env::var("REDIS_URL").expect("set REDIS_URL");
    let run = run();
    let prefix = format!("tp_cache_{run}_");
    let app = builder("redis", {
        let prefix = prefix.clone();
        move |config| config.cache.prefix = prefix
    })
    .with_env("REDIS_URL", url)
    .create();
    app.scope(async move || {
        // A key of nobody's, which a `FLUSHDB` would take.
        let canary = format!("tp_cache_canary_{run}");
        let mut values = laravel::redis::connection("cache").unwrap();
        values.set(&canary, "1").await.unwrap();
        suite::all(&run.replace('_', "-")).await;
        assert!(values.exists(&canary).await.unwrap());
        values.del(&canary).await.unwrap();

        let mut found = 0;
        for name in ["cache", "default"] {
            let mut connection = laravel::redis::connection(name).unwrap();
            let keys: Vec<String> = client::cmd("KEYS")
                .arg(format!("{prefix}*"))
                .query_async(&mut connection)
                .await
                .unwrap();
            for key in keys {
                found += 1;
                let _: usize = connection.del(&key).await.unwrap();
            }
        }
        assert!(found > 0, "the entries were on this server");
    })
    .await;
}
