//! The engine side of `tenant:db-users`: what an engine backend implements.

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection, DatabaseError};

use super::failed;
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::middleware::{EngineError, registered_engines};
use crate::pool::ConnectionEngine;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantId};

/// The text stored on an account this crate manages, so it can tell its own accounts from others.
#[cfg_attr(not(any(feature = "mysql", feature = "postgres")), allow(dead_code))]
pub(crate) fn marker(database: &DatabaseName) -> String {
    format!("laravel-rust-tenancy-pro:{}", database.as_str())
}

/// What the engine needs to know about one tenant. Holds no credential.
#[derive(Debug, Clone)]
pub struct AccountTarget {
    /// The tenant.
    pub id: TenantId,
    /// Its database.
    pub database: DatabaseName,
    /// `tenants.db_engine`: the engine its database is on, or `None` for the application's default.
    pub engine: Option<ConnectionEngine>,
    /// `tenants.db_host`, if set.
    pub host: Option<String>,
    /// `tenants.db_port`, if set.
    pub port: Option<i64>,
    /// `tenants.db_user_host`, if set (MySQL: the host part of the account in use).
    pub user_host: Option<String>,
}

impl AccountTarget {
    /// Refuses unless the tenant's database is on `accounts`, the engine whose accounts a
    /// [`DbAccounts`] manages. The engine stored with the tenant decides, else the application's
    /// default one. When the application registered no engine, a tenant that names none is on the
    /// engine of the accounts. Every [`DbAccounts::check`] must call this first.
    ///
    /// # Errors
    ///
    /// The refusal; it names the engine.
    pub async fn check_engine(&self, accounts: ConnectionEngine) -> BackendResult<()> {
        let registered = registered_engines()
            .await
            .map_err(|e| failed("refusing", e))?;
        let engine = match (self.engine, &registered) {
            (Some(stored), Some(engines)) if engines.get(stored).is_none() => {
                return Err(failed("refusing", EngineError::NotConfigured(stored)));
            }
            (Some(stored), _) => stored,
            (None, Some(engines)) => engines.default_engine().kind(),
            (None, None) => accounts,
        };
        if engine == accounts {
            return Ok(());
        }
        Err(BackendError::new(match engine {
            ConnectionEngine::Sqlite => {
                "refusing: a `sqlite` tenant is a file and has no database account".to_owned()
            }
            _ => format!(
                "refusing: the tenant's database is on `{engine}`, and the registered accounts are \
                 for `{accounts}`"
            ),
        }))
    }
}

/// An account name on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// No account of that name.
    Missing,
    /// It carries this crate's marker for this database.
    Ours,
    /// It exists and this crate did not mark it.
    Foreign,
}

/// What a login with stored credentials did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Login {
    /// The account logs in to its database.
    Works,
    /// The server refused the account or password.
    Refused,
    /// The password is accepted but the account may not use the database.
    Denied,
}

/// One engine's account statements. `MysqlTenancy` registers the MySQL one; for PostgreSQL use
/// `postgres::PostgresDbAccounts`. No method returns or prints a password except as a [`Secret`].
pub trait DbAccounts: Send + Sync {
    /// The two account names of `database`; the first is the one `tenant:create` would use.
    ///
    /// # Errors
    ///
    /// When the database name cannot make an account name on this engine.
    fn names(&self, database: &DatabaseName) -> BackendResult<[String; 2]>;
    /// Whether an account in use must have `db_user_host` stored to count as this crate's.
    fn needs_user_host(&self) -> bool;
    /// The `db_user_host` to store with an account made now.
    fn new_user_host(&self) -> Option<String>;
    /// Refuses, before anything is read further or changed: a tenant on another engine
    /// ([`AccountTarget::check_engine`]), an unsupported server (MariaDB), a database outside this
    /// backend, or a tenant on another server than the admin connection's.
    fn check<'a>(&'a self, target: &'a AccountTarget) -> BoxFuture<'a, BackendResult<()>>;
    /// Looks an account up.
    fn find<'a>(
        &'a self,
        target: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<Found>>;
    /// Logs in as `account`. An unreachable server is an error, never [`Login::Refused`].
    fn login<'a>(
        &'a self,
        target: &'a AccountTarget,
        account: &'a str,
        password: &'a Secret,
    ) -> BoxFuture<'a, BackendResult<Login>>;
    /// Creates the marked account, limited to the tenant's database, and returns its password.
    /// It fails when the name exists.
    fn create<'a>(
        &'a self,
        target: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<Secret>>;
    /// Marks the account in use as this crate's.
    fn adopt<'a>(
        &'a self,
        target: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>>;
    /// Applies the grants of the account in use again.
    fn grant<'a>(
        &'a self,
        target: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>>;
    /// Drops a marked account. A missing one is a success.
    fn drop_account<'a>(
        &'a self,
        target: &'a AccountTarget,
        account: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>>;
}

/// Opens one connection from `config` and says whether the login works.
#[cfg_attr(not(any(feature = "mysql", feature = "postgres")), allow(dead_code))]
pub(crate) async fn try_login(config: ConnectionConfig) -> BackendResult<Login> {
    let connection: Connection = db::manager()
        .connect(config)
        .map_err(|e| failed("opening a tenant connection failed", e))?;
    let outcome = connection
        .query("SELECT 1")
        .use_write_connection()
        .select()
        .await;
    connection.close().await;
    let Err(error) = outcome else {
        return Ok(Login::Works);
    };
    let refused = error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error)
        .and_then(|e| classify(e.mysql_errno, e.code.as_deref()));
    refused.ok_or_else(|| failed("logging in as the tenant's account failed", error))
}

/// A server's refusal of a login: MySQL error 1045 and 1044, PostgreSQL SQLSTATE `28P01`, `28000`
/// and `42501`. `None` for anything else.
#[cfg_attr(not(any(feature = "mysql", feature = "postgres")), allow(dead_code))]
pub(super) fn classify(mysql_errno: Option<u16>, code: Option<&str>) -> Option<Login> {
    match (mysql_errno, code) {
        (Some(1044), _) => Some(Login::Denied),
        (Some(1045), _) => Some(Login::Refused),
        (Some(_), _) => None,
        (None, Some("28P01" | "28000")) => Some(Login::Refused),
        (None, Some("42501")) => Some(Login::Denied),
        _ => None,
    }
}
