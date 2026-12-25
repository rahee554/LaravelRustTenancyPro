//! `TenantJobRuntime::with_engine` on real SQLite files (feature `sqlite`, ADR-0009).
//!
//! A job for tenant A reads A's file and B's job reads B's; neither opens MySQL with the tenant
//! row's host. A tenant whose file is missing fails unrun, and a budget whose open pool for the
//! tenant was registered for MySQL refuses the SQLite job instead of reusing that connection.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, Source, SqliteOptions};
use laravel::context::add_hidden;
use laravel::queue::{IntoMiddleware, Queueable, job};
use laravel::time::ExactDuration;

use super::*;
use crate::backend::{BackendError, BoxFuture};
use crate::middleware::{ConnectionSettings, TenantEngine, test_support::serial};
use crate::pool::tests::{RecordingSink, tenant};
use crate::pool::{PoolBudget, PoolLimits};
use crate::sqlite::SqliteDirectory;
use crate::tenant::{Tenant, TenantId};

/// What each job body saw: its default connection, whether that connection is a SQLite source,
/// and the rows of `notes`.
static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

static POOLS: LazyLock<PoolBudget> =
    LazyLock::new(|| PoolBudget::new(PoolLimits::new(4, 300, 100).unwrap()));

/// The tenant files of this test process.
static DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    let path = std::env::temp_dir().join(format!("tp_sqljob_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create scratch dir");
    path
});

#[derive(Queueable)]
struct ReadNotes {
    n: u32,
}

#[job]
impl ReadNotes {
    fn middleware(&self) -> impl IntoMiddleware {
        TenantJob
    }

    async fn handle(self) -> laravel::Result<()> {
        let manager = db::manager();
        let name = manager.default_connection_name();
        let sqlite = matches!(manager.configuration(&name)?.source, Source::Sqlite(_));
        let conn = db::default_connection()?;
        let rows = db::query!(conn, "SELECT value FROM notes").select().await?;
        let values: Vec<String> = rows
            .iter()
            .map(|row| row.try_get::<String>("value").unwrap_or_default())
            .collect();
        SEEN.lock()
            .unwrap()
            .push(format!("{name} sqlite={sqlite} {}", values.join(",")));
        let _ = self.n;
        Ok(())
    }
}

struct Loader(HashMap<String, Tenant>);

impl TenantLoader for Loader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move { Ok(self.0.get(id.as_str()).cloned()) })
    }
}

fn create() -> Application {
    create_with(true)
}

/// A separate worker process: the runtime has no engine and takes the container's (M1).
fn create_inheriting() -> Application {
    create_with(false)
}

/// The runtime's engine is set explicitly (`own`) or left to the container, which then holds it.
fn create_with(own: bool) -> Application {
    let tenants = ["jqa", "jqb", "jqc", "jqm", "jqi"]
        .into_iter()
        .map(|id| (id.to_owned(), tenant(id)))
        .collect();
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::from(Duration::from_secs(10)),
        idle_timeout: ExactDuration::from(Duration::from_secs(60)),
    };
    let engine = TenantEngine::sqlite(SqliteDirectory::flat(&DIR).expect("scratch dir"));
    let mut runtime = TenantJobRuntime::new(Arc::new(Loader(tenants)), POOLS.clone(), settings);
    let registered = if own {
        runtime = runtime.with_engine(engine);
        None
    } else {
        Some(engine)
    };
    Application::configure()
        .with_config(|config, _| {
            // An unreachable MySQL central default: a job that leaked to it would fail.
            let central = ConnectionConfig::new("mysql://127.0.0.1:1/central");
            config
                .database
                .connections
                .insert("central".into(), central);
            config.database.default = "central".into();
        })
        .with_services(move |app| {
            app.instance(runtime);
            if let Some(engine) = registered {
                app.instance(engine);
            }
        })
        .create()
}

/// Creates `tenant_<id>.sqlite` with one row, through a throwaway connection of its own.
async fn seed_file(id: &str, value: &str) {
    let name = format!("seed-sqljob:{id}");
    let options = SqliteOptions::new()
        .filename(DIR.join(format!("tenant_{id}.sqlite")))
        .create_if_missing(true);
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

async fn run(app: &Application, id: &str) -> Result<(), String> {
    let id = id.to_owned();
    app.scope(async move || {
        add_hidden(TENANT_MARKER, id);
        laravel::queue::dispatch_sync(ReadNotes { n: 1 })
            .await
            .map_err(|e| e.to_string())
    })
    .await
}

fn seen() -> Vec<String> {
    SEEN.lock().unwrap().clone()
}

// Holding the std lock across awaits is the point: it keeps the whole test serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn sqlite_jobs_read_only_their_own_file_and_fail_closed(app: Application) {
    let _serial = serial();
    SEEN.lock().unwrap().clear();
    app.scope(async || {
        seed_file("jqa", "row-of-a").await;
        seed_file("jqb", "row-of-b").await;
        seed_file("jqm", "row-of-m").await;
    })
    .await;

    for id in ["jqa", "jqb", "jqa"] {
        run(&app, id).await.unwrap();
    }
    assert_eq!(
        seen(),
        [
            "tenant:jqa sqlite=true row-of-a",
            "tenant:jqb sqlite=true row-of-b",
            "tenant:jqa sqlite=true row-of-a",
        ]
    );

    // No file: refused before the job body, with the fixed message, and no file is created.
    let err = run(&app, "jqc").await.unwrap_err();
    assert!(err.contains("settings are invalid"), "{err}");
    assert!(!err.contains("tp_sqljob_"), "{err}");
    assert!(!DIR.join("tenant_jqc.sqlite").exists(), "file created");

    // A MySQL pool already open for `jqm` in the shared budget is never reused by the SQLite job,
    // even idle.
    let mysql = RecordingSink::default();
    drop(POOLS.acquire(&tenant("jqm"), &mysql).unwrap());
    let err = run(&app, "jqm").await.unwrap_err();
    assert!(err.contains("another database engine"), "{err}");
    assert_eq!(seen().len(), 3, "no refused job ran");
    let jqm = TenantId::new("jqm").unwrap();
    assert!(POOLS.evict(&jqm, &mysql));
    run(&app, "jqm").await.unwrap();
    assert_eq!(seen().last().unwrap(), "tenant:jqm sqlite=true row-of-m");
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create_inheriting)]
async fn an_engineless_worker_opens_the_container_sqlite_file_never_mysql(app: Application) {
    let _serial = serial();
    app.scope(async || seed_file("jqi", "row-of-i").await).await;
    SEEN.lock().unwrap().clear();
    run(&app, "jqi").await.unwrap();
    assert_eq!(seen(), ["tenant:jqi sqlite=true row-of-i"]);
}
