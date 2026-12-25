//! `TenantConnection::with_sqlite_directory` over HTTP, on real SQLite files (feature `sqlite`).
//!
//! Two tenant files each hold one row. A request for tenant A runs its handler's default-connection
//! query on A's file and sees only A's row; B sees only B's. The application default is an
//! unreachable MySQL `central`, so a query that leaked to central would fail instead of answering.
//! A tenant whose file is missing, or whose path is a directory, is refused before the handler.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use laravel::Application;
use laravel::config::database::SqliteOptions;
use laravel::testing::MakesHttpRequests;
use laravel::time::ExactDuration;

use super::*;
use crate::pool::tests::tenant;
use crate::pool::{PoolBudget, PoolLimits};

static POOLS: LazyLock<PoolBudget> =
    LazyLock::new(|| PoolBudget::new(PoolLimits::new(4, 300, 100).unwrap()));
static HANDLER_CALLS: AtomicUsize = AtomicUsize::new(0);

/// The directory of the tenant files, unique to this test process.
static DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    let path = std::env::temp_dir().join(format!("tp_sqlhttp_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create scratch dir");
    path
});

/// Test-only resolver: the tenant named in `x-test-tenant` (database `tenant_<id>`).
struct FakeResolver;

impl Middleware for FakeResolver {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        if let Some(id) = request.header("x-test-tenant").map(str::to_owned) {
            request
                .extensions_mut()
                .insert(TenantContext::new(Arc::new(tenant(&id))));
        }
        Ok(next.run(request).await)
    }
}

/// Answers with the connection the handler runs on and the row its default-connection query sees.
async fn note() -> String {
    HANDLER_CALLS.fetch_add(1, Ordering::SeqCst);
    let name = db::manager().default_connection_name();
    let seen = match db::default_connection() {
        Ok(conn) => match db::query!(conn, "SELECT value FROM notes").select().await {
            Ok(rows) => rows
                .iter()
                .map(|row| row.try_get::<String>("value").unwrap_or_default())
                .collect::<Vec<_>>()
                .join(","),
            Err(err) => format!("query-error: {err}"),
        },
        Err(_) => "no-connection".to_owned(),
    };
    format!("{name} {seen}")
}

fn create() -> Application {
    let directory = SqliteDirectory::flat(&DIR).expect("scratch dir is a directory");
    // Real timeouts: `ExactDuration::default()` is zero, and a zero acquire timeout fails a
    // first open that takes any time at all (`laravel-rust-core-0.5.0/src/time/exact.rs:47`).
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::from(Duration::from_secs(10)),
        idle_timeout: ExactDuration::from(Duration::from_secs(60)),
    };
    let middleware =
        TenantConnection::new(POOLS.clone(), settings).with_sqlite_directory(directory);
    Application::configure()
        .with_config(|config, _| {
            let central = ConnectionConfig::new("mysql://127.0.0.1:1/central");
            config
                .database
                .connections
                .insert("central".into(), central);
            config.database.default = "central".into();
        })
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                route
                    .get("/note", note)
                    .middleware(FakeResolver)
                    .middleware(middleware);
            });
        })
        .create()
}

/// Creates `tenant_<id>.sqlite` with one row, through a throwaway connection of its own.
async fn seed(id: &str, value: &str) {
    let path = DIR.join(format!("tenant_{id}.sqlite"));
    let name = format!("seed-sqlite:{id}");
    let options = SqliteOptions::new().filename(&path).create_if_missing(true);
    db::manager().add_connection(name.clone(), ConnectionConfig::sqlite(options));
    let conn = db::connection(&name).unwrap();
    db::query!(conn, "CREATE TABLE notes (value TEXT NOT NULL)")
        .statement()
        .await
        .unwrap();
    let value = value.to_owned();
    db::query!(conn, "INSERT INTO notes (value) VALUES ({value})")
        .statement()
        .await
        .unwrap();
    db::manager().remove_connection(&name);
}

// Holding the std lock across awaits is the point: it keeps the whole test serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn each_tenant_reads_only_its_own_sqlite_file(app: Application) {
    let _serial = crate::middleware::test_support::serial();
    seed("sqa", "row-of-a").await;
    seed("sqb", "row-of-b").await;
    let central = db::manager().default_connection_name();

    for (id, row) in [
        ("sqa", "row-of-a"),
        ("sqb", "row-of-b"),
        ("sqa", "row-of-a"),
    ] {
        let response = app.get("/note").header("x-test-tenant", id).await;
        response.assert_status(200);
        assert_eq!(response.text(), format!("tenant:{id} {row}"));
    }
    assert_eq!(db::manager().default_connection_name(), central);

    // A tenant with no file is refused before the handler runs, and no file is created.
    let calls = HANDLER_CALLS.load(Ordering::SeqCst);
    app.get("/note")
        .header("x-test-tenant", "sqc")
        .await
        .assert_status(500);
    assert!(!DIR.join("tenant_sqc.sqlite").exists(), "file created");

    // A directory where the file should be is refused the same way.
    std::fs::create_dir(DIR.join("tenant_sqd.sqlite")).unwrap();
    let response = app
        .get("/note")
        .header("x-test-tenant", "sqd")
        .header("accept", "application/json")
        .await;
    response.assert_status(500);
    let body = response.text();
    assert!(
        !body.contains("tp_sqlhttp_") && !body.contains("tenant_sqd"),
        "{body}"
    );
    assert_eq!(
        HANDLER_CALLS.load(Ordering::SeqCst),
        calls,
        "handler not run"
    );
    assert!(
        !db::manager()
            .connection_names()
            .iter()
            .any(|name| name == "tenant:sqc" || name == "tenant:sqd"),
        "no connection registered for a refused tenant"
    );
}

/// A MySQL pool already open for the tenant in the shared budget (a job runtime wired without the
/// SQLite engine) is never reused by the SQLite layer: fixed 500, handler not run.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_pool_of_another_engine_is_refused_over_http(app: Application) {
    let _serial = crate::middleware::test_support::serial();
    seed("sqe", "row-of-e").await;
    let mysql = crate::pool::tests::RecordingSink::default();
    drop(POOLS.acquire(&tenant("sqe"), &mysql).unwrap());
    let calls = HANDLER_CALLS.load(Ordering::SeqCst);
    let response = app
        .get("/note")
        .header("x-test-tenant", "sqe")
        .header("accept", "application/json")
        .await;
    response.assert_status(500);
    let body = response.text();
    assert!(
        body.contains("tenant database settings are invalid"),
        "{body}"
    );
    assert!(
        !body.contains("sqe") && !body.contains("tp_sqlhttp_"),
        "{body}"
    );
    assert_eq!(
        HANDLER_CALLS.load(Ordering::SeqCst),
        calls,
        "handler not run"
    );

    let sqe = crate::tenant::TenantId::new("sqe").unwrap();
    assert!(POOLS.evict(&sqe, &mysql));
    let response = app.get("/note").header("x-test-tenant", "sqe").await;
    response.assert_status(200);
    assert_eq!(response.text(), "tenant:sqe row-of-e");
}
