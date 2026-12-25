//! The SQLite backend: one SQLite file per tenant and a central file, all in a scratch directory
//! under the process temp dir. Jobs wait in the central database queue, or in Redis when a URL is
//! given (the tenant files stay SQLite either way).

use std::path::{Path, PathBuf};
use std::time::Duration;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::config::queue::{
    ConnectionConfig as QueueConnection, DatabaseFailedJobs, DatabaseQueue, FailedJobs,
};
use laravel::time::ExactDuration;
use laravel_rust_tenancy_pro::sqlite::SqliteDirectory;
use laravel_rust_tenancy_pro::tenant::{DatabaseName, TenantDatabase};
use laravel_rust_tenancy_pro::{Secret, TenantEngine};

use super::support::{self, Fixture, Kind};

/// `CREATE TABLE` for the framework's `jobs` table, as SQLite needs it.
pub const JOBS: &str = "CREATE TABLE jobs (\
    id INTEGER PRIMARY KEY AUTOINCREMENT, \
    queue VARCHAR(255) NOT NULL, \
    payload TEXT NOT NULL, \
    attempts INTEGER NOT NULL DEFAULT 0, \
    reserved_at TIMESTAMP(6), \
    available_at TIMESTAMP(6) NOT NULL, \
    created_at TIMESTAMP(6) NOT NULL)";

/// The `notes` table every job writes to, in every file.
pub const NOTES: &str = "CREATE TABLE notes (\
    run_id VARCHAR(64) NOT NULL, \
    tenant_id VARCHAR(64) NOT NULL, \
    job_id VARCHAR(128) NOT NULL)";

/// The `failed_jobs` table: refused and exhausted jobs are kept here, not discarded.
pub const FAILED: &str = "CREATE TABLE failed_jobs (\
    id INTEGER PRIMARY KEY AUTOINCREMENT, \
    job_id VARCHAR(36) NOT NULL UNIQUE, \
    connection VARCHAR(255) NOT NULL, \
    queue VARCHAR(255) NOT NULL, \
    payload TEXT NOT NULL, \
    error TEXT NOT NULL, \
    failed_at TIMESTAMP(6) NOT NULL)";

/// The scratch directory of one run: the process id and the run name keep two runs apart.
pub fn dir(run: &str) -> PathBuf {
    std::env::temp_dir().join(format!("tp_qwi_{}_{run}", std::process::id()))
}

/// The SQLite file a tenant's database name names inside `root`.
pub fn tenant_file(root: &Path, id: &str) -> PathBuf {
    root.join(format!("tenant_{id}.sqlite"))
}

/// A tenant's database: its file is `tenant_<id>.sqlite`; the host, user and password are unused.
pub fn database(id: &str) -> TenantDatabase {
    TenantDatabase::new(
        "localhost",
        DatabaseName::new(format!("tenant_{id}")).expect("a database name"),
        "unused",
        Secret::new("unused"),
    )
}

/// Builds the application for `label` with `count` tenants, starting from an empty directory.
/// `redis` selects the Redis queue for the jobs.
pub fn app(label: &str, count: usize, redis: Option<String>) -> Application {
    let kind = if redis.is_some() {
        redis_kind()
    } else {
        Kind::Database
    };
    let fixture = Fixture::new(label, count, kind);
    let root = dir(&fixture.run);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch dir");
    support::register(&fixture.tenants, database);

    let directory = SqliteDirectory::flat(&root).expect("scratch directory");
    let runtime = support::runtime(TenantEngine::sqlite(directory));
    let probes: Vec<(String, PathBuf)> = fixture
        .tenants
        .iter()
        .map(|id| (Fixture::probe(id), tenant_file(&root, id)))
        .collect();
    let central = root.join("central.sqlite");

    Application::configure()
        .with_config(move |config, _| {
            let sqlite = |file: PathBuf| {
                ConnectionConfig::sqlite(
                    SqliteOptions::new()
                        .filename(file)
                        .create_if_missing(true)
                        .busy_timeout(ExactDuration::from(Duration::from_secs(30))),
                )
            };
            config
                .database
                .connections
                .insert("central".into(), sqlite(central.clone()));
            config.database.default = "central".into();
            for (name, file) in &probes {
                config
                    .database
                    .connections
                    .insert(name.clone(), sqlite(file.clone()));
            }
            config.queue.connections.insert(
                support::DATABASE_QUEUE.into(),
                QueueConnection::Database(DatabaseQueue::new().connection("central")),
            );
            config.queue.failed =
                FailedJobs::Database(DatabaseFailedJobs::new().connection("central"));
            #[cfg(feature = "redis")]
            {
                if let Some(url) = &redis {
                    config.redis.connections.insert(
                        support::REDIS_QUEUE.into(),
                        laravel::config::redis::ConnectionConfig::new(url.as_str()),
                    );
                    config.queue.connections.insert(
                        support::REDIS_QUEUE.into(),
                        QueueConnection::Redis(
                            laravel::config::queue::RedisQueue::new()
                                .connection(support::REDIS_QUEUE),
                        ),
                    );
                }
            }
        })
        .with_services(move |app| {
            app.instance(runtime);
        })
        .create()
}

#[cfg(feature = "redis")]
fn redis_kind() -> Kind {
    Kind::Redis
}

#[cfg(not(feature = "redis"))]
fn redis_kind() -> Kind {
    unreachable!("a Redis queue needs the redis feature")
}

/// Creates the central tables and every tenant's `notes` table, before any job runs.
pub async fn prepare(app: &Application, fx: &Fixture) {
    support::exec(app, "central", JOBS).await;
    support::exec(app, "central", NOTES).await;
    support::exec(app, "central", FAILED).await;
    for tenant in &fx.tenants {
        support::exec(app, &Fixture::probe(tenant), NOTES).await;
    }
}

/// Removes the scratch directory. Call it after the application is dropped, so the files are free.
pub fn teardown(label: &str) {
    let _ = std::fs::remove_dir_all(dir(label));
}

/// Drops the application, so its files are free, then removes the scratch directory.
pub async fn finish(app: Application, fx: &Fixture) {
    drop(app);
    teardown(&fx.run);
}
