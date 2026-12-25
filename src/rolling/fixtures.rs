//! A central SQLite file with the real central migrations, and a backend whose tenants are one
//! SQLite file each, made when their first migration runs. For the offline tests of the rollout
//! and of `tenant:rollout`.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::container::Registrar;
use laravel::db::{self, AssertSqlSafe};
use laravel::testing::MakesConsoleRequests;

use crate::backend::{BackendError, BackendResult, BoxFuture, TenancyBackend};
use crate::domain::Domain;
use crate::plan::Target;

/// The migrations every tenant should have.
pub(crate) const EXPECTED: [&str; 2] = ["core_1", "inv_1"];

fn failed(error: impl std::fmt::Display) -> BackendError {
    BackendError::new(error.to_string())
}

/// Tenants as SQLite files, with faults to order.
#[derive(Default)]
pub(crate) struct Backend {
    dir: PathBuf,
    /// `inv_1` fails for these tenants, with a message that must never be shown.
    pub(crate) failing: Mutex<BTreeSet<&'static str>>,
    /// The migrations of these tenants panic.
    pub(crate) panicking: Mutex<BTreeSet<&'static str>>,
    /// How long a migration takes, in milliseconds.
    pub(crate) slow: AtomicU64,
    begun: Mutex<Vec<String>>,
    running: AtomicUsize,
    most: AtomicUsize,
}

impl Backend {
    fn file(&self, tenant: &str) -> PathBuf {
        self.dir.join(format!("tenant_{tenant}.sqlite"))
    }

    /// The tenants whose migrations were started, in order.
    pub(crate) fn begun(&self) -> Vec<String> {
        self.begun.lock().unwrap().clone()
    }

    /// The most tenants that were migrated at once.
    pub(crate) fn most(&self) -> usize {
        self.most.load(Ordering::SeqCst)
    }

    /// The migrations recorded in the tenant's file; none when it has no file.
    pub(crate) fn recorded(&self, tenant: &str) -> Vec<String> {
        let file = self.file(tenant);
        if !file.exists() {
            return Vec::new();
        }
        let conn = rusqlite::Connection::open(file).unwrap();
        let mut read = conn.prepare("SELECT name FROM migrations").unwrap();
        let names = read.query_map([], |row| row.get::<_, String>(0)).unwrap();
        names.collect::<Result<_, _>>().unwrap()
    }

    fn write(&self, tenant: &str, pending: &[String]) -> BackendResult<()> {
        let conn = rusqlite::Connection::open(self.file(tenant)).map_err(failed)?;
        conn.execute_batch("CREATE TABLE IF NOT EXISTS migrations (name TEXT PRIMARY KEY)")
            .map_err(failed)?;
        for name in pending {
            if name == "inv_1" && self.failing.lock().unwrap().contains(tenant) {
                return Err(BackendError::new("duplicate entry for hunter2"));
            }
            conn.execute_batch(&format!(
                "CREATE TABLE {name} (id INTEGER); INSERT INTO migrations VALUES ('{name}');"
            ))
            .map_err(failed)?;
        }
        Ok(())
    }
}

fn id(target: &Target) -> BackendResult<&str> {
    match target {
        Target::Tenant(id) => Ok(id),
        Target::Central => Err(BackendError::new(
            "a rollout never touches the central database",
        )),
    }
}

impl TenancyBackend for Backend {
    fn tenant_for_domain<'a>(
        &'a self,
        _domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async { Ok(None) })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn expected_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move { id(target).map(|_| EXPECTED.map(str::to_owned).to_vec()) })
    }

    fn recorded_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move { id(target).map(|id| self.recorded(id)) })
    }

    fn pending_seeders<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn apply_migrations<'a>(
        &'a self,
        target: &'a Target,
        pending: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let tenant = id(target)?;
            self.begun.lock().unwrap().push(tenant.to_owned());
            let panics = self.panicking.lock().unwrap().contains(tenant);
            assert!(!panics, "ordered by the test");
            let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(now, Ordering::SeqCst);
            let slow = Duration::from_millis(self.slow.load(Ordering::SeqCst));
            laravel::task::sleep(slow).await;
            let done = self.write(tenant, pending);
            self.running.fetch_sub(1, Ordering::SeqCst);
            done
        })
    }
}

/// The central database and the backend; the files are removed on drop.
pub(crate) struct Fixture {
    dir: PathBuf,
    pub(crate) backend: Arc<Backend>,
    pub(crate) app: Application,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    /// A migrated central database with these active tenants.
    pub(crate) async fn new(tenants: &[&str]) -> Self {
        let backend_too = |app: &mut Registrar, backend: Arc<Backend>| {
            app.instance_as::<dyn TenancyBackend>(backend);
        };
        Self::with(tenants, backend_too).await
    }

    /// As [`new`](Self::new), with `services` in place of registering the backend.
    pub(crate) async fn with(
        tenants: &[&str],
        services: impl FnOnce(&mut Registrar, Arc<Backend>) + Send + 'static,
    ) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("tp_rolling_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create the scratch directory");
        let backend = Arc::new(Backend {
            dir: dir.clone(),
            ..Backend::default()
        });
        let (central, registered) = (dir.join("central.sqlite"), Arc::clone(&backend));
        let app = Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_config(move |config, _| {
                let options = SqliteOptions::new()
                    .filename(&central)
                    .create_if_missing(true);
                let central = ConnectionConfig::sqlite(options);
                config
                    .database
                    .connections
                    .insert("central".into(), central);
                config.database.default = "central".into();
            })
            .with_services(move |app: &mut Registrar| {
                crate::migrations::register(app);
                crate::commands::register(app);
                services(app, registered);
            })
            .create();
        app.command("migrate --database=central")
            .await
            .assert_successful();
        let fixture = Self { dir, backend, app };
        for tenant in tenants {
            fixture
                .sql(&format!(
                    "INSERT INTO tenants (id, status) VALUES ('{tenant}', 'active')"
                ))
                .await;
        }
        fixture
    }

    /// Runs a statement on the central database, as another process would.
    pub(crate) async fn sql(&self, sql: &str) {
        let sql = sql.to_owned();
        self.app
            .scope(async || {
                let conn = db::connection("central").unwrap();
                conn.query(AssertSqlSafe(sql)).statement().await.unwrap();
            })
            .await;
    }

    /// Makes the worker look as if its process died long ago.
    pub(crate) async fn end_lease(&self) {
        self.sql("UPDATE tenant_rollouts SET lease_until = 1").await;
    }
}
