//! The `database` backend on a SQLite central database, whose calls wait and so can be switched
//! away from.

use std::future::poll_fn;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::Poll;

use laravel::cache;
use laravel::config::database::{
    ConnectionConfig, SqliteJournalMode, SqliteOptions, SqliteSynchronous,
};
use laravel::time::ToSpan as _;

use super::*;

/// A folder for one test's central database, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("tp_cache_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create the scratch directory");
        Self(path)
    }

    async fn app(&self) -> Application {
        let file = self.0.join("central.sqlite");
        let app = builder("database", move |config| {
            // Two connections that open a new file at once can fail to switch it to WAL.
            let options = SqliteOptions::new()
                .filename(&file)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Delete)
                .synchronous(SqliteSynchronous::Off);
            let central = ConnectionConfig::sqlite(options);
            config
                .database
                .connections
                .insert("central".into(), central);
            config.database.default = "central".into();
        })
        .create();
        app.scope(async || live::create_tables("central").await)
            .await;
        app
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[laravel::test]
async fn every_check_of_the_suite_holds_on_sqlite() {
    let scratch = Scratch::new();
    let app = scratch.app().await;
    app.scope(async || suite::all("s").await).await;
}

/// Starts `call` in tenant `a` and goes on with it in tenant `b`.
async fn switched<F: Future>(call: F) -> F::Output {
    let mut call = pin!(call);
    let first = at(
        Some("a"),
        poll_fn(|cx| Poll::Ready(call.as_mut().poll(cx).is_pending())),
    )
    .await;
    assert!(first, "the call waits for the database");
    at(Some("b"), call).await
}

#[laravel::test]
async fn a_call_that_waits_while_the_tenant_changes_stays_in_the_first_one() {
    let scratch = Scratch::new();
    let app = scratch.app().await;
    app.scope(async || {
        let get = || cache::get::<String>("k");
        switched(cache::put("k", "A", 1.minute())).await.unwrap();
        assert_eq!(at(Some("b"), get()).await.unwrap(), None);
        assert_eq!(switched(get()).await.unwrap().as_deref(), Some("A"));

        at(Some("b"), cache::put("k", "B", 1.minute()))
            .await
            .unwrap();
        switched(cache::flush()).await.unwrap();
        assert_eq!(at(Some("a"), get()).await.unwrap(), None);
        assert_eq!(at(Some("b"), get()).await.unwrap().as_deref(), Some("B"));

        let lock = cache::lock("job", 1.minute()).unwrap();
        assert!(switched(lock.acquire()).await.unwrap());
        let of = |tenant| at(Some(tenant), lock.is_owned());
        assert!(of("a").await.unwrap());
        assert!(!of("b").await.unwrap());
        assert!(at(Some("b"), lock.release()).await.unwrap());
        assert!(!of("a").await.unwrap());

        // Without its record a lock is looked for in the tenant where the release started.
        assert!(at(Some("a"), lock.acquire()).await.unwrap());
        let records = laravel::db::connection("central").unwrap();
        let records = records.table("cache_locks");
        let removed = records.filter(laravel::db::col("key").like("app_own:%"));
        assert_eq!(removed.delete().await.unwrap(), 1);
        assert!(switched(lock.release()).await.unwrap());
        assert!(!of("a").await.unwrap());
    })
    .await;
}

#[laravel::test]
async fn pruning_removes_expired_rows_only_and_needs_no_tenant() {
    let scratch = Scratch::new();
    let app = scratch.app().await;
    app.scope(async || {
        let long = cache::put("long", 1, 1.hour());
        at(Some("a"), long).await.unwrap();
        at(Some("b"), cache::put("short", 1, Duration::from_millis(5)))
            .await
            .unwrap();
        laravel::task::sleep(Duration::from_millis(30)).await;
        let store = cache::manager().default_store().unwrap();
        assert!(store.prune().await.unwrap());
        // Two generations and the long entry are left.
        let rows = laravel::db::connection("central").unwrap().table("cache");
        assert_eq!(rows.count().await.unwrap(), 3);
        assert!(at(Some("a"), cache::has("long")).await.unwrap());
    })
    .await;
}
