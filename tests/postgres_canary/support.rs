//! Helpers for the live PostgreSQL canary (`postgres_canary.rs`): the server read from
//! `TENANCY_PG_URL` (never printed), the app, scratch cleanup and refusal checks that read the
//! server's SQLSTATE.
//!
//! Scratch objects: databases `tp_pg_a`, `tp_pg_b`, `tp_pg_c`, `tp_pg_intruder`, `tp_pg_central`,
//! `tp_pg_ns_a`, `tp_pg_ns_b` and the roles `tr_tp_pg_a`, `tr_tp_pg_b`, `tr_tp_pg_c`,
//! `tr_tp_pg_ns_a`, `tr_tp_pg_ns_b` (the names `tenant_role_name` generates for those databases),
//! `tp_pg_intruder` and the non-superuser admin `tp_pg_admin_ns`. Each is dropped by its exact
//! name, before and after the run.

use std::io::Write as _;
use std::time::Duration;

use laravel::config::database::{ConnectionConfig, SslMode};
use laravel::db::{AssertSqlSafe, Connection, DatabaseError};
use laravel_rust_tenancy_pro::postgres::{PostgresConnectionSettings, ProvisionedRole};
use laravel_rust_tenancy_pro::{
    ConnectionSettings, DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus,
};

pub const URL: &str = "TENANCY_PG_URL";
/// The admin connection, on the database the URL names (for example `postgres`).
pub const ADMIN: &str = "tp_pg_admin";
pub const PREFIX: &str = "tp_pg_";
pub const DB_A: &str = "tp_pg_a";
pub const DB_B: &str = "tp_pg_b";
pub const DB_C: &str = "tp_pg_c";
pub const ROLE_A: &str = "tr_tp_pg_a";
pub const ROLE_B: &str = "tr_tp_pg_b";
pub const ROLE_C: &str = "tr_tp_pg_c";
/// What a refused `CREATE DATABASE` or `CREATE ROLE` would have made; dropped in case it was not.
pub const INTRUDER: &str = "tp_pg_intruder";
/// A stand-in for the central database, closed to `PUBLIC` as ADR-0010 tells operators to do.
pub const DB_CENTRAL: &str = "tp_pg_central";
/// Databases made, and roles provisioned, by the non-superuser admin.
pub const DB_NS_A: &str = "tp_pg_ns_a";
pub const DB_NS_B: &str = "tp_pg_ns_b";
pub const ROLE_NS_A: &str = "tr_tp_pg_ns_a";
pub const ROLE_NS_B: &str = "tr_tp_pg_ns_b";
/// The non-superuser admin (`LOGIN CREATEDB CREATEROLE`), made by the canary.
pub const NS_ADMIN: &str = "tp_pg_admin_ns";
const DBS: [&str; 7] = [DB_A, DB_B, DB_C, INTRUDER, DB_CENTRAL, DB_NS_A, DB_NS_B];
/// Tenant roles before the admin that made some of them.
const ROLES: [&str; 7] = [
    ROLE_A, ROLE_B, ROLE_C, INTRUDER, ROLE_NS_A, ROLE_NS_B, NS_ADMIN,
];
/// Databases that get an admin connection of their own (`tp_pg_admin_<db>`).
const TENANT_DBS: [&str; 3] = [DB_A, DB_B, DB_C];

/// The server from `postgres://user:password@host:port/database[?query]`. Holds the URL, so it is
/// never `Debug`; no error built here repeats the URL or the password.
pub struct Server {
    raw: String,
    /// `postgres://` or `postgresql://`.
    scheme: String,
    /// `postgres://user:password@host:port`, without the database and the query.
    authority: String,
    /// The database the URL names (the admin's maintenance or central database).
    pub database: String,
    /// `?sslmode=...` and the rest of the query, or empty.
    query: String,
    /// `host:port`, as stored in a tenant record.
    pub endpoint: String,
    /// The URL's `sslmode`, used for the tenant connections too; `prefer` when absent.
    pub ssl_mode: SslMode,
    /// The password as written in the URL, to check that no error repeats it.
    pub password: String,
}

impl Server {
    pub fn parse(url: &str) -> Result<Self, String> {
        let rest = url
            .strip_prefix("postgres://")
            .or_else(|| url.strip_prefix("postgresql://"))
            .ok_or(format!(
                "{URL} must start with postgres:// or postgresql://"
            ))?;
        let (path, query) = match rest.split_once('?') {
            Some((path, query)) => (path, format!("?{query}")),
            None => (rest, String::new()),
        };
        let host_part = path.split('/').next().unwrap_or_default();
        let (creds, endpoint) = host_part
            .rsplit_once('@')
            .ok_or(format!("{URL} needs user:password@host:port"))?;
        let password = creds.split_once(':').map(|(_, p)| p).unwrap_or_default();
        if endpoint.is_empty() || !path.contains('/') {
            return Err(format!("{URL} needs a host and a database name"));
        }
        let mode = query
            .trim_start_matches('?')
            .split('&')
            .find_map(|pair| pair.strip_prefix("sslmode="));
        let ssl_mode = match mode {
            Some(mode) => mode
                .parse()
                .map_err(|_| format!("{URL} has an unknown sslmode"))?,
            None => SslMode::Prefer,
        };
        let scheme = url.len() - rest.len();
        let database = path.split_once('/').map(|(_, db)| db).unwrap_or_default();
        Ok(Self {
            raw: url.to_owned(),
            scheme: url[..scheme].to_owned(),
            authority: url[..scheme + host_part.len()].to_owned(),
            database: database.to_owned(),
            query,
            endpoint: endpoint.to_owned(),
            ssl_mode,
            password: password.to_owned(),
        })
    }

    /// The user the URL logs in as.
    #[allow(dead_code)] // used by `postgres_backup_live.rs`
    pub fn user(&self) -> String {
        let rest = &self.authority[self.scheme.len()..];
        rest.split([':', '@']).next().unwrap_or_default().to_owned()
    }

    /// The same server and credentials, on `database`.
    pub fn url_for(&self, database: &str) -> String {
        format!("{}/{database}{}", self.authority, self.query)
    }

    /// The same server, logged in as `user` with `password` (letters and digits only), on
    /// `database`.
    pub fn url_as(&self, user: &str, password: &str, database: &str) -> String {
        let (scheme, endpoint, query) = (&self.scheme, &self.endpoint, &self.query);
        format!("{scheme}{user}:{password}@{endpoint}/{database}{query}")
    }
}

/// Registers the connection `name` to `url` (opened lazily) and returns it.
pub fn register(name: &str, url: String) -> Result<Connection, String> {
    laravel::db::manager().add_connection(name, ConnectionConfig::new(url));
    connection(name)
}

/// Writes a finding of the run straight to stderr (the harness captures `eprintln!`).
pub fn report(line: &str) {
    let _ = writeln!(std::io::stderr(), "postgres_canary: {line}");
}

/// The URL, when set and not blank.
pub fn url() -> Option<String> {
    std::env::var(URL).ok().filter(|url| !url.trim().is_empty())
}

/// Writes the skip notice straight to the process's stderr: the test harness captures
/// `eprintln!`, so a passing test would otherwise hide it.
pub fn skip(test: &str) {
    let _ = writeln!(
        std::io::stderr(),
        "SKIPPED {test}: {URL} is not set, so the live PostgreSQL canary did not run"
    );
}

/// The admin connection on `database`.
pub fn admin_on(database: &str) -> String {
    format!("{ADMIN}_{database}")
}

/// The app, with the admin connections when `TENANCY_PG_URL` is set and none otherwise, so a run
/// without the variable reaches the test body and skips there instead of panicking here.
pub fn live_app() -> laravel::Application {
    let server = url().and_then(|url| Server::parse(&url).ok());
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let Some(server) = &server else { return };
            let c = &mut config.database.connections;
            c.insert(ADMIN.into(), ConnectionConfig::new(server.raw.clone()));
            for db in TENANT_DBS {
                c.insert(admin_on(db), ConnectionConfig::new(server.url_for(db)));
            }
            config.database.default = ADMIN.into();
        })
        .create()
}

pub fn err(what: &str) -> impl Fn(laravel::Error) -> String + '_ {
    move |e| format!("{what}: {e}")
}

pub fn check(ok: bool, what: &str) -> Result<(), String> {
    ok.then_some(()).ok_or_else(|| what.to_owned())
}

pub fn connection(name: &str) -> Result<Connection, String> {
    laravel::db::connection(name).map_err(err(name))
}

/// Runs `sql` unprepared (simple query protocol: `CREATE DATABASE` refuses a transaction block).
pub async fn run(conn: &Connection, sql: &str) -> Result<(), String> {
    conn.query(AssertSqlSafe(sql.to_owned()))
        .unprepared()
        .await
        .map(|_| ())
        .map_err(|e| format!("{sql}: {e}"))
}

/// The single `bigint` value of `sql`, 0 when it returns no row.
pub async fn number(conn: &Connection, sql: &str) -> Result<i64, String> {
    let value = conn.query(AssertSqlSafe(sql.to_owned())).scalar::<i64>();
    Ok(value.await.map_err(err(sql))?.unwrap_or(0))
}

/// Whether the boolean `expression` is true, read from the catalog on `conn`.
pub async fn holds(conn: &Connection, expression: &str) -> Result<bool, String> {
    Ok(number(conn, &format!("SELECT ({expression})::int::bigint")).await? == 1)
}

pub async fn text(conn: &Connection, sql: &str) -> Result<String, String> {
    let value = conn.query(AssertSqlSafe(sql.to_owned())).scalar::<String>();
    Ok(value.await.map_err(err(sql))?.unwrap_or_default())
}

/// Drops every scratch database (sessions on it are ended), then every scratch role.
pub async fn reset() {
    let Ok(admin) = connection(ADMIN) else { return };
    for db in DBS {
        let _ = run(
            &admin,
            &format!("DROP DATABASE IF EXISTS \"{db}\" WITH (FORCE)"),
        )
        .await;
    }
    for role in ROLES {
        let _ = run(&admin, &format!("DROP ROLE IF EXISTS \"{role}\"")).await;
    }
}

/// Registers a connection that logs in as `role` on `database`, built by the crate's own
/// `PostgresConnectionSettings::connection_config`, exactly as the middleware builds it.
pub fn tenant_connection(
    server: &Server,
    role: &ProvisionedRole,
    database: &str,
    name: &str,
) -> Result<Connection, String> {
    let tenant = Tenant {
        id: TenantId::new(name).map_err(|e| e.to_string())?,
        status: TenantStatus::Active,
        database: TenantDatabase::new(
            server.endpoint.clone(),
            DatabaseName::new(database).map_err(|e| e.to_string())?,
            role.role.as_str(),
            role.password.clone(),
        ),
    };
    let timeouts = ConnectionSettings {
        acquire_timeout: Duration::from_secs(10).into(),
        idle_timeout: Duration::from_secs(30).into(),
    };
    let settings = PostgresConnectionSettings::new(timeouts).with_ssl_mode(server.ssl_mode);
    let config = settings
        .connection_config(&tenant, 2)
        .map_err(|e| e.to_string())?;
    laravel::db::manager().add_connection(name, config);
    connection(name)
}

pub async fn close(conn: Connection, name: &str) {
    conn.close().await;
    laravel::db::manager().remove_connection(name);
}

/// The SQLSTATE of a statement the server must refuse. Fails when the statement runs, when the
/// error carries no SQLSTATE in `codes`, or when any of `secrets` appears in the error.
pub async fn refused(
    conn: &Connection,
    sql: &str,
    codes: &[&str],
    secrets: &[&str],
) -> Result<String, String> {
    let Err(e) = conn.query(AssertSqlSafe(sql.to_owned())).unprepared().await else {
        return Err(format!("the server allowed: {sql}"));
    };
    let message = e.to_string();
    let leaked = secrets.iter().any(|s| !s.is_empty() && message.contains(s));
    check(!leaked, &format!("{sql}: a password in the error"))?;
    let code = e
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error)
        .and_then(|server| server.code.clone());
    match code {
        Some(code) if codes.contains(&code.as_str()) => Ok(code),
        other => Err(format!(
            "{sql}: expected SQLSTATE {codes:?}, got {other:?}: {message}"
        )),
    }
}
