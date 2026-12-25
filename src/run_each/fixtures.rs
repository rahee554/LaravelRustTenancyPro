//! SQLite tenants for the offline tests of the run and of `tenant:run`: one file per tenant with
//! its own `notes` row, and a central SQLite file with the `tenants` and maintenance tables.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db;
use laravel::time::ExactDuration;

use crate::backend::{BackendError, BoxFuture};
use crate::middleware::{ConnectionSettings, TenantEngine};
use crate::pool::{PoolBudget, PoolLimits};
use crate::queue::{TenantJobRuntime, TenantLoader};
use crate::run_each::TenantSource;
use crate::sqlite::SqliteDirectory;
use crate::tenant::{Tenant, TenantId, TenantStatus};

struct Loader(BTreeMap<String, Tenant>);

impl TenantLoader for Loader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move { Ok(self.0.get(id.as_str()).cloned()) })
    }
}

/// A scratch directory with tenants, removed on drop.
pub(crate) struct Fixture {
    dir: PathBuf,
    pub(crate) pools: PoolBudget,
    pub(crate) runtime: TenantJobRuntime,
    loader: Arc<Loader>,
    ids: Vec<(String, TenantStatus)>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn sqlite(path: PathBuf) -> ConnectionConfig {
    ConnectionConfig::sqlite(SqliteOptions::new().filename(path).create_if_missing(true))
}

fn create_database(path: PathBuf, sql: &str) {
    let conn = rusqlite::Connection::open(path).expect("open test database");
    conn.execute_batch(sql).expect("create test tables");
}

fn settings() -> ConnectionSettings {
    ConnectionSettings {
        acquire_timeout: ExactDuration::from(Duration::from_secs(10)),
        idle_timeout: ExactDuration::from(Duration::from_secs(60)),
    }
}

/// The parts that live in one process.
fn process(dir: &Path, loader: &Arc<Loader>, limits: PoolLimits) -> (PoolBudget, TenantJobRuntime) {
    let pools = PoolBudget::new(limits);
    let engine = TenantEngine::sqlite(SqliteDirectory::flat(dir).expect("scratch dir"));
    let runtime =
        TenantJobRuntime::new(loader.clone(), pools.clone(), settings()).with_engine(engine);
    (pools, runtime)
}

impl Fixture {
    /// Active tenants `ids`, in a budget of `capacity` pools.
    pub(crate) fn new(ids: &[&str], capacity: u32) -> Self {
        let tenants: Vec<_> = ids.iter().map(|id| (*id, TenantStatus::Active)).collect();
        Self::with_status(&tenants, capacity)
    }

    pub(crate) fn with_status(tenants: &[(&str, TenantStatus)], capacity: u32) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("tp_run_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");

        let mut map = BTreeMap::new();
        let mut central = String::from(
            "CREATE TABLE tenants (id TEXT NOT NULL PRIMARY KEY);
             CREATE TABLE tenancy_maintenance (scope VARCHAR(80) NOT NULL PRIMARY KEY,
                 message TEXT NULL, retry_after BIGINT NULL, started_at BIGINT NOT NULL);",
        );
        for (id, status) in tenants {
            let mut tenant = crate::pool::tests::tenant(id);
            tenant.status = *status;
            create_database(
                dir.join(format!("{}.sqlite", tenant.database.name.as_str())),
                &format!("CREATE TABLE notes (owner TEXT); INSERT INTO notes VALUES ('{id}');"),
            );
            central.push_str(&format!("INSERT INTO tenants VALUES ('{id}');"));
            map.insert((*id).to_owned(), tenant);
        }
        create_database(dir.join("central.sqlite"), &central);

        let loader = Arc::new(Loader(map));
        let limits = PoolLimits::new(1, capacity, capacity).expect("limits");
        let (pools, runtime) = process(&dir, &loader, limits);
        Self {
            dir,
            pools,
            runtime,
            loader,
            ids: tenants
                .iter()
                .map(|(id, status)| ((*id).to_owned(), *status))
                .collect(),
        }
    }

    /// What a restart of the process does: the databases stay, the pool budget and the runtime are
    /// new. A budget is for one application, whose database manager holds the pools it counts.
    pub(crate) fn restart(&mut self) {
        let limits = self.pools.limits();
        (self.pools, self.runtime) = process(&self.dir, &self.loader, limits);
    }

    /// A runtime on this fixture's files and pools that loads its tenants with `loader`.
    pub(crate) fn runtime_with(&self, loader: Arc<dyn TenantLoader>) -> TenantJobRuntime {
        let engine = TenantEngine::sqlite(SqliteDirectory::flat(&self.dir).expect("scratch dir"));
        TenantJobRuntime::new(loader, self.pools.clone(), settings()).with_engine(engine)
    }

    /// An application whose default connection is the central test database.
    pub(crate) fn application(
        &self,
        services: impl FnOnce(&mut laravel::container::Registrar) + Send + 'static,
    ) -> Application {
        self.application_with(|_| {}, services, |_| {})
    }

    /// As [`application`](Self::application), with further config and routes.
    pub(crate) fn application_with(
        &self,
        configure: impl FnOnce(&mut laravel::config::Config) + 'static,
        services: impl FnOnce(&mut laravel::container::Registrar) + Send + 'static,
        routes: impl FnOnce(&mut laravel::routing::Routing) + 'static,
    ) -> Application {
        let central = self.dir.join("central.sqlite");
        assert!(!self.ids.is_empty());
        Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_config(move |config, _| {
                config
                    .database
                    .connections
                    .insert("central".into(), sqlite(central.clone()));
                config.database.default = "central".into();
                configure(config);
            })
            .with_services(services)
            .with_routing(move |routing, _| routes(routing))
            .create()
    }
}

/// A source that serves these pages in turn; `None` is a page that cannot be read.
pub(crate) struct Paged(pub(crate) Vec<Option<Vec<&'static str>>>);

impl TenantSource for Paged {
    fn page<'a>(
        &'a self,
        after: Option<&'a str>,
        _limit: usize,
    ) -> BoxFuture<'a, Result<Vec<String>, BackendError>> {
        Box::pin(async move {
            let ends_with = |page: &Option<Vec<&str>>| {
                page.as_ref().is_some_and(|p| p.last().copied() == after)
            };
            let next = match after {
                None => 0,
                Some(_) => self
                    .0
                    .iter()
                    .position(ends_with)
                    .map_or(self.0.len(), |i| i + 1),
            };
            match self.0.get(next) {
                None => Ok(Vec::new()),
                Some(None) => Err(BackendError::new("password=hunter2")),
                Some(Some(page)) => Ok(page.iter().map(|id| (*id).to_owned()).collect()),
            }
        })
    }
}

/// The `owner` rows of the default connection, joined.
pub(crate) async fn owners() -> laravel::Result<String> {
    let conn = db::default_connection()?;
    let rows = conn.query("SELECT owner FROM notes").select().await?;
    let owners: Vec<String> = rows
        .iter()
        .map(|row| row.try_get::<String>("owner").unwrap_or_default())
        .collect();
    Ok(owners.join(","))
}
