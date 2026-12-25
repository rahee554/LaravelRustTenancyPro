//! Throw-away tenants for an application's own tests (feature `testing`).
//!
//! [`TestTenants`] makes one SQLite file per tenant in a fresh temporary directory and builds a
//! test application that serves them with the same [`InitializeTenancy`], [`TenantConnection`]
//! and [`TenantJobRuntime`] a real application uses. Nothing here sets a tenant by hand: a request
//! names its tenant by host, and a host that names none gets 404.
//!
//! **Not for production.** The feature is never a default. A build without debug assertions (a
//! release build) stops with a compile error while it is on. There is no middleware, resolver or
//! loader to add to an application of your own: the only way in is [`TestTenants::app`], which
//! panics unless `APP_ENV` is `testing`. Enable the feature in `[dev-dependencies]` only.
//!
//! **SQLite only.** The tenants are SQLite files. MySQL, MariaDB and PostgreSQL tenants are not
//! made by these helpers: SQL that only those engines accept must be tested against a server.
//!
//! Every helper panics on a mistake, as a test assertion does. The directory is removed when
//! [`TestTenants`] is dropped, also while a panic unwinds.

#[cfg(not(debug_assertions))]
compile_error!(
    "the `testing` feature of laravel-rust-tenancy-pro is for tests only: enable it in \
     [dev-dependencies], never in a release build"
);

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use laravel::Application;
use laravel::config::app::Environment;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::time::ExactDuration;

use crate::identity::MARK_TABLE;
use crate::middleware::{ConnectionSettings, InitializeTenancy, TenantConnection};
use crate::pool::{PoolBudget, PoolLimits};
use crate::provider::TenancyServiceProvider;
use crate::queue::{JobPolicy, TenantJobRuntime, TenantStamp, restore_tenant, stamp_dispatch};
use crate::resolver::DomainResolver;
use crate::secret::Secret;
use crate::sqlite::SqliteDirectory;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

mod database;
mod registry;

use database::execute;
use registry::{Registry, host};

/// What every central database starts with: the tables `tenant:run` reads.
const CENTRAL_SCHEMA: &str = "
    CREATE TABLE tenants (id TEXT NOT NULL PRIMARY KEY);
    CREATE TABLE tenancy_maintenance (scope VARCHAR(80) NOT NULL PRIMARY KEY,
        message TEXT NULL, retry_after BIGINT NULL, started_at BIGINT NOT NULL);";

/// What every tenant database starts with: the framework's `database` session table, which strict
/// mode requires in each tenant's database.
const TENANT_SCHEMA: &str = "
    CREATE TABLE sessions (id TEXT NOT NULL PRIMARY KEY, user_id INTEGER NULL,
        ip_address TEXT NULL, user_agent TEXT NULL, payload TEXT NOT NULL,
        last_activity DATETIME NOT NULL);
    CREATE INDEX sessions_user_id_index ON sessions (user_id);
    CREATE INDEX sessions_last_activity_index ON sessions (last_activity);";

/// Throw-away active tenants on SQLite files. See the [module documentation](self).
///
/// Declare it before the application it builds, so the application is dropped first and its
/// database files can be removed.
pub struct TestTenants {
    directory: PathBuf,
    tenants: Arc<Vec<Tenant>>,
}

impl std::fmt::Debug for TestTenants {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.tenants.iter().map(|tenant| &tenant.id))
            .finish()
    }
}

impl Drop for TestTenants {
    fn drop(&mut self) {
        // A connection that is still closing holds its file on Windows for a moment.
        for _ in 0..50 {
            match std::fs::remove_dir_all(&self.directory) {
                Ok(()) => return,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        eprintln!("tenancy testing: a temporary tenant directory could not be removed");
    }
}

/// A directory no other test or process uses.
fn fresh_directory() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let path = std::env::temp_dir().join(format!(
        "tenancy_pro_testing_{}_{}_{nanos}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir(&path).expect("create a temporary directory for the test tenants");
    path
}

impl TestTenants {
    /// Makes an active tenant, with its own database file, for each id.
    ///
    /// # Panics
    ///
    /// Panics on an invalid or repeated id, or when a file cannot be made.
    pub fn new(ids: &[&str]) -> Self {
        let tenants: Vec<Tenant> = ids
            .iter()
            .enumerate()
            .map(|(n, id)| {
                assert!(!ids[..n].contains(id), "tenant id `{id}` is given twice");
                Tenant {
                    id: TenantId::new(*id).expect("a valid tenant id"),
                    status: TenantStatus::Active,
                    database: TenantDatabase::new(
                        "localhost",
                        DatabaseName::new(format!("test_{n}")).expect("a valid database name"),
                        "",
                        Secret::new(""),
                    ),
                }
            })
            .collect();
        // Made first, so the directory is removed if a later step panics.
        let made = Self {
            directory: fresh_directory(),
            tenants: Arc::new(tenants),
        };
        execute(&made.central(), CENTRAL_SCHEMA);
        for tenant in made.tenants.iter() {
            execute(&made.file(tenant), TENANT_SCHEMA);
            let id = tenant.id.as_str();
            // The mark of `crate::identity`, for an application that switches the check on.
            execute(
                &made.file(tenant),
                &format!(
                    "CREATE TABLE {MARK_TABLE} (id BIGINT NOT NULL PRIMARY KEY, \
                     tenant_id VARCHAR(64) NOT NULL);
                     INSERT INTO {MARK_TABLE} VALUES (1, '{id}');"
                ),
            );
            // A tenant id is `[a-z0-9_-]`, so it needs no quoting.
            execute(
                &made.central(),
                &format!("INSERT INTO tenants VALUES ('{id}')"),
            );
        }
        made
    }

    /// The temporary directory that holds the database files.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    fn central(&self) -> PathBuf {
        self.directory.join("central.sqlite")
    }

    fn file(&self, tenant: &Tenant) -> PathBuf {
        self.directory
            .join(format!("{}.sqlite", tenant.database.name.as_str()))
    }

    fn find(&self, id: &str) -> (usize, &Tenant) {
        self.tenants
            .iter()
            .enumerate()
            .find(|(_, tenant)| tenant.id.as_str() == id)
            .unwrap_or_else(|| panic!("`{id}` is not one of the test tenants"))
    }

    /// The URL of `path` (starting with `/`) on the host of tenant `id`.
    ///
    /// # Panics
    ///
    /// Panics for an unknown id.
    pub fn url(&self, id: &str, path: &str) -> String {
        format!("http://{}{path}", host(self.find(id).0))
    }

    /// A test application (`APP_ENV=testing`) that serves these tenants: tenancy on the `web` and
    /// `api` groups, a tenant job runtime for queued jobs and `tenant:run`, and a SQLite central
    /// database. Add your routes and services in `configure`; do not add a
    /// [`TenancyServiceProvider`] there. No `.env` file is read.
    ///
    /// # Panics
    ///
    /// Panics when the application cannot be built, or `configure` changed `APP_ENV`.
    pub fn app(
        &self,
        configure: impl FnOnce(ApplicationBuilder) -> ApplicationBuilder,
    ) -> Application {
        let pools = PoolBudget::new(PoolLimits::new(3, 300, 100).expect("valid pool limits"));
        let settings = ConnectionSettings {
            acquire_timeout: ExactDuration::from(Duration::from_secs(10)),
            idle_timeout: ExactDuration::from(Duration::from_secs(60)),
        };
        let directory = SqliteDirectory::flat(&self.directory).expect("the test directory");
        let connection =
            TenantConnection::new(pools.clone(), settings).with_sqlite_directory(directory);
        let registry = Arc::new(Registry(Arc::clone(&self.tenants)));
        let resolver = InitializeTenancy::new(
            Box::new(DomainResolver),
            registry.clone(),
            registry.clone(),
            "x-tenant",
        );
        let runtime = TenantJobRuntime::new(registry, pools, settings)
            .with_engine(connection.engine().clone());
        let central = self.central();
        let builder = Application::configure()
            .for_testing(&self.directory)
            .with_env("SESSION_DRIVER", "database")
            .with_config(move |config, _| {
                let options = SqliteOptions::new().filename(central);
                config
                    .database
                    .connections
                    .insert("central".into(), ConnectionConfig::sqlite(options));
                config.database.default = "central".into();
            })
            .with_providers(move |providers| {
                providers.add(TenancyServiceProvider::new().with_http(resolver, connection));
            })
            .with_services(move |app| {
                app.instance(runtime);
            });
        let app = configure(builder).create();
        assert!(
            app.config().app.env == Environment::Testing,
            "test tenants are served only with APP_ENV=testing"
        );
        app
    }

    /// Runs `work` as tenant `id`: its connection is the default database connection and a job
    /// dispatched by `work` runs for it. `app` must come from [`app`](Self::app).
    ///
    /// A console command that `work` starts does not stay in the tenant (the framework gives a
    /// command a context of its own). Test a command through `tenant:run`.
    ///
    /// # Panics
    ///
    /// Panics for an unknown id, an application that did not come from [`app`](Self::app), or when
    /// `work` panics.
    pub async fn as_tenant<T>(
        &self,
        app: &Application,
        id: &str,
        work: impl AsyncFnOnce() -> T,
    ) -> T {
        let id = self.find(id).1.id.clone();
        app.scope(async move || {
            let runtime = laravel::resolve::<TenantJobRuntime>()
                .await
                .expect("an application from TestTenants::app");
            let stamp = TenantStamp::from_payload(Some(id.as_str())).expect("a valid tenant id");
            let loader = runtime.loader();
            let context = restore_tenant(&stamp, JobPolicy::default(), |id| async move {
                loader.load(&id).await
            })
            .await
            .expect("an active test tenant");
            let lease = runtime
                .lease_context(&context)
                .await
                .expect("a tenant connection");
            stamp_dispatch(&context);
            let connection = lease.connection_name().to_owned();
            // `work` is called inside the future, so all of it sees the tenant's connection.
            let done = db::using_connection(connection, async move { work().await }).await;
            drop(lease);
            done
        })
        .await
    }
}
