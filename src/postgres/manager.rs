// Adapted from laravel-rust-tenancy, src/database/postgres.rs (`PostgresDatabaseManager`: create,
// close to PUBLIC, drop with retry, exists, prefix restriction). MIT License, Copyright (c) 2026
// Jonathan MacGregor; see references/laravel-rust-tenancy/LICENSE. Changed: a prefix is required,
// errors are `BackendError`s, and names and roles are validated rather than escaped.

//! Creating and dropping PostgreSQL tenant databases.

use std::fmt;
use std::time::Duration;

use laravel::db::{self, AssertSqlSafe, Connection, Driver};
use laravel::time::ExactDuration;

use super::identifier::{PgIdentifierError, validate_pg_identifier, validate_pg_role};
use super::retry::{DROP_BACKOFF, is_in_use, retry_while, server_code};
use super::sql;
use crate::backend::{BackendError, BackendResult};
use crate::identifiers::validate_identifier;

/// Creates and drops tenant databases on a PostgreSQL server through an admin connection, which
/// must not be connected to the database it creates or drops.
///
/// **Every create and drop is restricted to a prefix** (for example `tenant_`): a name that does
/// not start with it, or is only the prefix, is refused before any SQL is built. The maintenance
/// and template databases are refused by [`validate_pg_identifier`] whatever the prefix. A new
/// database is closed to `PUBLIC` at once; when that fails it is dropped again.
pub struct PostgresDatabaseManager {
    admin: Connection,
    prefix: String,
    /// The role tenant connections log in as, given back `CONNECT` and `TEMPORARY` on each new
    /// database once `PUBLIC`'s are revoked.
    connect_role: Option<String>,
}

/// Names only: the admin connection's configuration may hold a password.
impl fmt::Debug for PostgresDatabaseManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostgresDatabaseManager")
            .field("admin", &self.admin.name())
            .field("prefix", &self.prefix)
            .field("connect_role", &self.connect_role)
            .finish()
    }
}

impl PostgresDatabaseManager {
    /// A manager that runs its statements on `admin`, outside any transaction open on it, and
    /// creates or drops only databases under `prefix`.
    ///
    /// # Errors
    ///
    /// [`BackendError`] when `admin` is not a PostgreSQL connection or `prefix` is not
    /// `[A-Za-z0-9_]{1,64}`.
    pub fn new(admin: Connection, prefix: impl Into<String>) -> BackendResult<Self> {
        if admin.driver() != Driver::Postgres {
            return Err(BackendError::new(
                "the admin connection is not a PostgreSQL connection",
            ));
        }
        let prefix = prefix.into();
        check_prefix(&prefix)?;
        Ok(Self {
            admin: admin.outside_transaction(),
            prefix,
            connect_role: None,
        })
    }

    /// [`new`](Self::new) on the registered connection `name`. Must run inside the application.
    ///
    /// # Errors
    ///
    /// [`BackendError`] when the connection is not defined, or as [`new`](Self::new).
    pub fn from_connection(name: &str, prefix: impl Into<String>) -> BackendResult<Self> {
        let admin = db::connection(name)
            .map_err(|e| fail("the admin database connection is unavailable", e))?;
        Self::new(admin, prefix)
    }

    /// Grants `CONNECT` and `TEMPORARY` on each new database to `role`, the login tenant
    /// connections use when they have no role of their own. It does not combine with per-tenant
    /// roles: that shared role could still reach every tenant database, so
    /// [`create_tenant_role`](Self::create_tenant_role) refuses to run on a manager that has one.
    /// Only this manager is checked, so never create databases for per-tenant roles through another
    /// manager that has a connect role.
    ///
    /// # Errors
    ///
    /// [`BackendError`] when `role` is not `[A-Za-z0-9_.-]{1,63}`.
    pub fn with_connect_role(mut self, role: impl Into<String>) -> BackendResult<Self> {
        let role = role.into();
        validate_pg_role(&role).map_err(|e| BackendError::new(e.to_string()))?;
        self.connect_role = Some(role);
        Ok(self)
    }

    /// The prefix every created or dropped database must start with.
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// The admin connection, outside any transaction (for the per-tenant role functions).
    pub(super) fn admin(&self) -> &Connection {
        &self.admin
    }

    /// The shared connect role, if one is set (per-tenant roles refuse to combine with it).
    pub(super) fn connect_role(&self) -> Option<&str> {
        self.connect_role.as_deref()
    }

    /// Creates `database` and closes it to `PUBLIC`. It refuses connections until it is closed.
    /// If closing or opening fails the database is dropped again, and the error says whether that
    /// worked. A database whose `CREATE DATABASE` failed is never dropped, even when a lost
    /// connection means this call may have made it: it could be someone else's. The error then
    /// says to check it by hand.
    ///
    /// # Errors
    ///
    /// [`BackendError`] when the name is refused or a statement fails.
    pub async fn create(&self, database: &str) -> BackendResult<()> {
        self.create_closed(database, None).await?;
        if let Err(error) = self.open(database).await {
            return Err(match self.drop(database).await {
                Ok(()) => fail(
                    "the new database could not be opened, so it was dropped again",
                    error,
                ),
                Err(dropped) => BackendError::new(format!(
                    "the new tenant database could not be opened ({error}) and could not be \
                     dropped again ({dropped}); drop it by hand"
                )),
            });
        }
        Ok(())
    }

    /// [`create`](Self::create) without opening the database. `limit` is a connection limit
    /// written by the `CREATE DATABASE` statement itself; [`open`](Self::open) removes it.
    pub(crate) async fn create_closed(
        &self,
        database: &str,
        limit: Option<i32>,
    ) -> BackendResult<()> {
        check_target(&self.prefix, database)?;
        let mut create = sql::create_database(database).map_err(|e| refused(&e))?;
        if let Some(limit) = limit {
            create.push_str(&format!(" CONNECTION LIMIT {limit}"));
        }
        self.run(create)
            .await
            .map_err(|e| create_failed(server_code(&e), &e))?;
        if let Err(error) = self.close_new(database).await {
            return Err(match self.drop(database).await {
                Ok(()) => fail(
                    "the new database could not be closed to PUBLIC, so it was dropped again",
                    error,
                ),
                Err(dropped) => BackendError::new(format!(
                    "the new tenant database could not be closed to PUBLIC ({error}) and could \
                     not be dropped again ({dropped}); drop it by hand"
                )),
            });
        }
        Ok(())
    }

    /// Closes an existing database under the prefix to `PUBLIC`, as `create` does.
    pub(crate) async fn close(&self, database: &str) -> BackendResult<()> {
        check_target(&self.prefix, database)?;
        self.close_new(database)
            .await
            .map_err(|e| fail("closing the tenant database to PUBLIC failed", e))
    }

    /// Lets connections into a database that `create_closed` made.
    pub(crate) async fn open(&self, database: &str) -> BackendResult<()> {
        check_target(&self.prefix, database)?;
        let open = sql::open_database(database).map_err(|e| refused(&e))?;
        self.run(open)
            .await
            .map_err(|e| fail("opening the tenant database failed", e))
    }

    /// Drops `database`, terminating the sessions the admin role may signal, and retries while
    /// another session still holds it. Dropping a database that is already gone succeeds.
    ///
    /// # Errors
    ///
    /// [`BackendError`] when the name is refused or the drop fails.
    pub async fn drop(&self, database: &str) -> BackendResult<()> {
        check_target(&self.prefix, database)?;
        let statement = sql::drop_database(database).map_err(|e| refused(&e))?;
        retry_while(DROP_BACKOFF, is_in_use, sleep, || {
            self.run(statement.clone())
        })
        .await
        .map_err(|e| fail("dropping the tenant database failed", e))
    }

    /// Whether a database named `database` exists. Read only; not restricted to the prefix.
    ///
    /// # Errors
    ///
    /// [`BackendError`] when the name is refused or the query fails.
    pub async fn exists(&self, database: &str) -> BackendResult<bool> {
        validate_pg_identifier(database).map_err(|e| refused(&e))?;
        self.admin
            .query(sql::DATABASE_EXISTS)
            .bind(database)
            .use_write_connection()
            .scalar::<i64>()
            .await
            .map(|found| found.is_some())
            .map_err(|e| fail("checking for the tenant database failed", e))
    }

    /// Revokes `PUBLIC`'s `CONNECT` and `TEMPORARY` on the new database and gives them to the
    /// connect role, if one is set.
    async fn close_new(&self, database: &str) -> laravel::Result<()> {
        let revoke = sql::revoke_public(database).map_err(sql_error)?;
        self.run(revoke).await?;
        if let Some(role) = &self.connect_role {
            let grant = sql::grant_if_role_exists(database, role).map_err(sql_error)?;
            self.run(grant).await?;
        }
        Ok(())
    }

    /// Runs `statement` unprepared (simple query protocol): `CREATE DATABASE` and `DROP DATABASE`
    /// cannot run inside a transaction block, and `DO` takes no parameters. The text comes only
    /// from [`sql`], built from validated names.
    async fn run(&self, statement: String) -> laravel::Result<()> {
        self.admin
            .query(AssertSqlSafe(statement))
            .unprepared()
            .await
            .map(|_| ())
    }
}

/// Refuses a prefix outside the crate allow-list, so a prefix can never be empty.
fn check_prefix(prefix: &str) -> BackendResult<()> {
    validate_identifier(prefix)
        .map(|_| ())
        .map_err(|_| BackendError::new("the tenant database prefix is not [A-Za-z0-9_]{1,64}"))
}

/// Refuses `database` unless it is a valid PostgreSQL name that starts with `prefix` and is
/// longer than it. Messages are fixed and never repeat the name.
pub(crate) fn check_target(prefix: &str, database: &str) -> BackendResult<()> {
    validate_pg_identifier(database).map_err(|e| refused(&e))?;
    if database.len() <= prefix.len() || !database.starts_with(prefix) {
        return Err(BackendError::new(
            "refusing: the database name is outside the tenant database prefix",
        ));
    }
    Ok(())
}

fn sql_error(error: PgIdentifierError) -> laravel::Error {
    laravel::Error::msg(error.to_string())
}

fn refused(cause: &dyn fmt::Display) -> BackendError {
    BackendError::new(format!("refusing the database name: {cause}"))
}

/// A backend error: a fixed context plus the framework's message. The SQL here holds no password.
fn fail(context: &str, cause: impl fmt::Display) -> BackendError {
    BackendError::new(format!("{context}: {cause}"))
}

/// The error of a failed `CREATE DATABASE`, which left any database of that name alone.
///
/// The framework runs a statement again when its connection is lost
/// (`laravel-rust-database-0.5.0/src/db/query.rs:1130-1143`), and this one cannot run in a
/// transaction, which would prevent that. So `42P04` (duplicate database) may describe a database
/// the first run made, still open to `PUBLIC`; it looks the same as one that was there before.
pub(super) fn create_failed(code: Option<&str>, cause: &dyn fmt::Display) -> BackendError {
    let context = match code {
        Some("42P04") => {
            "creating the tenant database failed: one of that name exists and was left alone (if \
             the server connection was lost during this create, this call may have made it, still \
             open to PUBLIC; check it before dropping it by hand)"
        }
        Some(_) => "creating the tenant database failed",
        None => {
            "creating the tenant database failed without an answer from the server; check whether \
             the database exists, because it would still be open to PUBLIC"
        }
    };
    fail(context, cause)
}

fn sleep(wait: Duration) -> impl std::future::Future<Output = ()> {
    laravel::task::sleep(ExactDuration::from(wait))
}
