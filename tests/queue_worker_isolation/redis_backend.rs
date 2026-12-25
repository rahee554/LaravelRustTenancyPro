//! The Redis backend: the jobs wait in Redis, the tenant files stay SQLite (see `sqlite`). Cleanup
//! deletes only the keys of the queues a test used. It never flushes a database.

use laravel::Application;
use laravel::redis;

use super::checks;
use super::sqlite;
use super::support::Fixture;

/// Environment variable that names the throw-away Redis server.
pub const URL: &str = "TENANCY_PRO_TEST_REDIS_URL";

/// The keys one queue uses, as the framework's Redis driver names them: `queues:{<queue>}` and five
/// suffixes (`laravel-rust-queue` `redis.rs`, `keys`).
pub fn keys(queue: &str) -> [String; 6] {
    [
        "",
        ":delayed",
        ":reserved",
        ":payloads",
        ":attempts",
        ":notify",
    ]
    .map(|suffix| format!("queues:{{{queue}}}{suffix}"))
}

/// The application for `label`: `count` tenants, SQLite tenant files, the jobs in Redis.
pub fn app(label: &str, count: usize) -> Application {
    let url = std::env::var(URL)
        .unwrap_or_else(|_| panic!("set {URL} to the throw-away Redis server to run this test"));
    sqlite::app(label, count, Some(url))
}

/// Deletes the keys of `queues`, so a run starts and ends with none of its own keys left.
async fn forget(app: &Application, queues: &[String]) {
    let keys: Vec<String> = queues.iter().flat_map(|queue| keys(queue)).collect();
    app.scope(async move || {
        let conn = redis::connection(super::support::REDIS_QUEUE).expect("the Redis connection");
        for key in keys {
            let _: i64 = conn
                .command("DEL")
                .arg(key)
                .await
                .expect("DEL of a test key");
        }
    })
    .await;
}

/// Clears this run's leftover keys, then creates the central and tenant tables.
pub async fn prepare(app: &Application, fx: &Fixture) {
    let queues = checks::queues(fx).await;
    forget(app, &queues).await;
    sqlite::prepare(app, fx).await;
}

/// Deletes this run's queue keys, drops the application, then removes the scratch directory.
pub async fn finish(app: Application, fx: &Fixture) {
    let queues = checks::queues(fx).await;
    forget(&app, &queues).await;
    sqlite::finish(app, fx).await;
}

/// How many jobs wait on `queue`: ready, delayed and reserved.
pub async fn waiting(app: &Application, connection: &str, queue: &str) -> i64 {
    let (connection, queue) = (connection.to_owned(), queue.to_owned());
    app.scope(async move || {
        let conn = redis::connection(&connection).expect("the Redis connection");
        let [ready, delayed, reserved, ..] = keys(&queue);
        let ready: i64 = conn.command("LLEN").arg(ready).await.expect("LLEN");
        let delayed: i64 = conn.command("ZCARD").arg(delayed).await.expect("ZCARD");
        let reserved: i64 = conn.command("ZCARD").arg(reserved).await.expect("ZCARD");
        ready + delayed + reserved
    })
    .await
}
