//! The MySQL backend: tenant databases and the central database on a live server, and the jobs in
//! the central database queue. The server comes from `TENANCY_PRO_TEST_MYSQL_URL`, as in
//! `tests/mysql_integration.rs`. Every database name carries the run tag (see `support::RUN_TAG`),
//! so `prepare` creates only new databases and `finish` drops only those. The URL, login and
//! password are never printed or written.

use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::config::queue::{
    ConnectionConfig as QueueConnection, DatabaseFailedJobs, DatabaseQueue, FailedJobs,
};
use laravel_rust_tenancy_pro::tenant::{DatabaseName, TenantDatabase};
use laravel_rust_tenancy_pro::{Secret, TenantEngine};

use super::sqlite::NOTES;
use super::support::{self, Fixture, Kind};

/// Environment variable that names the disposable MySQL server and database.
pub const URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";

/// The framework's `jobs` table for MySQL.
const JOBS: &str = "CREATE TABLE jobs (\
    id BIGINT AUTO_INCREMENT PRIMARY KEY, \
    queue VARCHAR(255) NOT NULL, \
    payload LONGTEXT NOT NULL, \
    attempts INT NOT NULL DEFAULT 0, \
    reserved_at DATETIME(6) NULL, \
    available_at DATETIME(6) NOT NULL, \
    created_at DATETIME(6) NOT NULL, \
    INDEX jobs_queue_index (queue))";

/// The framework's `failed_jobs` table for MySQL.
const FAILED: &str = "CREATE TABLE failed_jobs (\
    id BIGINT AUTO_INCREMENT PRIMARY KEY, \
    job_id VARCHAR(36) NOT NULL UNIQUE, \
    connection VARCHAR(255) NOT NULL, \
    queue VARCHAR(255) NOT NULL, \
    payload LONGTEXT NOT NULL, \
    error LONGTEXT NOT NULL, \
    failed_at DATETIME(6) NOT NULL)";

/// The owner's URL, read once. It is never printed.
fn url() -> String {
    std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"))
}

/// The parts of the owner's URL the test needs. The server part keeps its percent-encoding (it is
/// put back into URLs as written); the user and password are decoded (they are plain values).
struct Target {
    /// `mysql://user:password@host:port`, as written in the URL.
    server: String,
    /// `host:port`, for the tenant records.
    host: String,
    user: String,
    password: String,
    /// The query string, with its `?`, or empty.
    query: String,
}

/// Splits `url` into its parts. The database name and the query string are dropped from the
/// server part; the query is kept for the database URLs.
fn target(url: &str) -> Target {
    let (main, query) = match url.split_once('?') {
        Some((main, query)) => (main, format!("?{query}")),
        None => (url, String::new()),
    };
    let (server, _database) = main.rsplit_once('/').expect("a URL that names a database");
    let rest = server.strip_prefix("mysql://").expect("a mysql:// URL");
    let (userinfo, host) = rest
        .rsplit_once('@')
        .expect("a URL with user:password@host");
    let (user, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
    Target {
        server: server.to_owned(),
        host: host.to_owned(),
        user: percent_decode(user),
        password: percent_decode(password),
        query,
    }
}

/// Decodes `%XX` escapes. A malformed escape is kept as written. The message names no value.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let decoded = text
                .get(at + 1..at + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok());
            if let Some(byte) = decoded {
                out.push(byte);
                at += 3;
                continue;
            }
        }
        out.push(bytes[at]);
        at += 1;
    }
    String::from_utf8(out).expect("a MySQL URL whose escapes decode to UTF-8")
}

/// The URL of `database` on the same server, with the same query string.
fn on_database(target: &Target, database: &str) -> String {
    format!("{}/{}{}", target.server, database, target.query)
}

fn central(run: &str) -> String {
    format!("tp_qwi_{run}_central")
}

fn tenant_database(id: &str) -> String {
    format!("tp_qwi_{id}")
}

/// Every database of a fixture: the central one and one per tenant.
fn databases(fx: &Fixture) -> Vec<String> {
    let mut names = vec![central(&fx.run)];
    names.extend(fx.tenants.iter().map(|id| tenant_database(id)));
    names
}

/// The application for `label` with `count` tenants on the live server.
pub fn app(label: &str, count: usize) -> Application {
    let url = url();
    let target = target(&url);
    let fixture = Fixture::new(label, count, Kind::Database);
    let (host, user, password) = (
        target.host.clone(),
        target.user.clone(),
        target.password.clone(),
    );
    support::register(&fixture.tenants, |id| {
        TenantDatabase::new(
            host.as_str(),
            DatabaseName::new(tenant_database(id)).expect("a database name"),
            user.as_str(),
            Secret::new(password.as_str()),
        )
    });
    let runtime = support::runtime(TenantEngine::MySql);

    let central_url = on_database(&target, &central(&fixture.run));
    let probes: Vec<(String, String)> = fixture
        .tenants
        .iter()
        .map(|id| {
            (
                Fixture::probe(id),
                on_database(&target, &tenant_database(id)),
            )
        })
        .collect();

    Application::configure()
        .with_config(move |config, _| {
            config
                .database
                .connections
                .insert("setup".into(), ConnectionConfig::new(url.clone()));
            config
                .database
                .connections
                .insert("central".into(), ConnectionConfig::new(central_url.clone()));
            config.database.default = "central".into();
            for (name, database_url) in &probes {
                config
                    .database
                    .connections
                    .insert(name.clone(), ConnectionConfig::new(database_url.clone()));
            }
            config.queue.connections.insert(
                support::DATABASE_QUEUE.into(),
                QueueConnection::Database(DatabaseQueue::new().connection("central")),
            );
            config.queue.failed =
                FailedJobs::Database(DatabaseFailedJobs::new().connection("central"));
        })
        .with_services(move |app| {
            app.instance(runtime);
        })
        .create()
}

/// Creates the fixture's databases (new names, so none exists yet), then the tables in them.
pub async fn prepare(app: &Application, fx: &Fixture) {
    for database in databases(fx) {
        support::exec(app, "setup", &format!("CREATE DATABASE {database}")).await;
    }
    support::exec(app, "central", JOBS).await;
    support::exec(app, "central", NOTES).await;
    support::exec(app, "central", FAILED).await;
    for tenant in &fx.tenants {
        support::exec(app, &Fixture::probe(tenant), NOTES).await;
    }
}

/// Drops the fixture's databases, then the application.
pub async fn finish(app: Application, fx: &Fixture) {
    for database in databases(fx) {
        support::exec(
            &app,
            "setup",
            &format!("DROP DATABASE IF EXISTS {database}"),
        )
        .await;
    }
    drop(app);
}
