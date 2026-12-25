//! Shared-database mode: many tenants in one PostgreSQL database, kept apart by the server
//! (ADR-0014). Off unless the application asks for it; a database per tenant stays the default.
//!
//! Each tenant table has a `tenant_id` column and row-level security ([`protect_table`]). The
//! application logs in with a role that owns nothing and cannot bypass the policies.
//! [`SharedDatabase`] opens a transaction, sets the tenant for that transaction only, and runs the
//! work in it. A query that runs anywhere else on the connection has no tenant: it reads no row and
//! its writes are refused, raw SQL included.
//!
//! ```ignore
//! let shared = SharedDatabase::new(DefaultConnection::new("tenants")?);
//! // HTTP: the whole request runs in one transaction of its tenant.
//! let tenancy = TenantConnection::from_config(&config)?.with_shared_database(shared.clone());
//! // Elsewhere: a scope is proof that the tenant exists and is active.
//! let open = shared
//!     .run(&scope, async |tx| tx.query("SELECT count(*) FROM orders").scalar::<i64>().await)
//!     .await?;
//! ```
//!
//! # What it does not stop
//!
//! The tenant is a setting of the transaction, and any SQL on the connection can change it. The
//! server therefore protects against a forgotten filter, a wrong id and a wrong join, but not
//! against SQL that sets another tenant on purpose, such as an SQL injection.
//!
//! # Engines
//!
//! PostgreSQL only. MySQL, MariaDB and SQLite have no row-level security and are refused with
//! [`SharedDatabaseError::Engine`].
//!
//! Framework facts (laravel-rust-database 0.5.0, cargo registry source): `Connection::begin`
//! (`src/db/connection.rs:200`) begins a savepoint inside a transaction of the same task;
//! `Transaction::scope` (`src/db/transaction.rs:260`) makes every query on the connection join it;
//! a transaction that is dropped discards its connection (`rollback_on_drop`, `:968`), and a commit
//! after a failed statement fails (`finish_commit`, `:357`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use laravel::db::{self, AssertSqlSafe, Connection, Transaction};
use laravel::http::{Next, Request, Response};

use crate::database_mode::DefaultConnection;
use crate::scope::TenantScope;

mod error;
mod sql;

pub use error::SharedDatabaseError;

use error::{entered, postgres_only};

/// The shared database: the name of its connection, whose login is the restricted one. Clones share
/// one safety check.
#[derive(Clone, Debug)]
pub struct SharedDatabase {
    connection: DefaultConnection,
    /// Tables that every tenant may read, as `schema.table`.
    common: Arc<Vec<String>>,
    /// Whether [`problems`](Self::problems) has found nothing in this process.
    checked: Arc<AtomicBool>,
}

impl SharedDatabase {
    /// The shared database on `connection`, a name in the application's `database.connections`.
    pub fn new(connection: DefaultConnection) -> Self {
        Self {
            connection,
            common: Arc::default(),
            checked: Arc::default(),
        }
    }

    /// Names a table or view that holds no tenant's data and that every tenant may read, as
    /// `schema.table` (for example `public.countries`). The login must not be able to change it.
    #[must_use]
    pub fn with_common_table(mut self, table: impl Into<String>) -> Self {
        Arc::make_mut(&mut self.common).push(table.into());
        self.checked = Arc::default();
        self
    }

    /// Runs `work` in one transaction of the tenant of `scope`, and commits when it returns `Ok`.
    /// On an error everything it wrote is rolled back.
    ///
    /// Inside `work` the shared connection is the default one, so models and `db::query!` join the
    /// transaction. Inside a `run` of the same tenant this is a savepoint.
    ///
    /// # Errors
    ///
    /// [`SharedDatabaseError`] before `work` is called: a tenant with its own database, another
    /// engine, a `read` endpoint, a login that can bypass row security, a database with
    /// [`problems`](Self::problems), or a transaction of another tenant. After that, the error of
    /// `work` or of the database.
    ///
    /// Only the record that `scope` was made from is checked: load the tenant again for each job,
    /// because a record read before the tenant got its own database still leads to its old rows here.
    pub async fn run<T, F>(&self, scope: &TenantScope, work: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&mut Transaction<'_>) -> laravel::Result<T>,
    {
        let mut tx = self.enter(scope).await?;
        match db::using_connection(self.connection.as_str(), tx.scope(work)).await {
            Ok(value) => tx.commit().await.map(|()| value),
            Err(error) => {
                // A rollback that fails discards the connection; the first error is the useful one.
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Runs the rest of a request in one transaction of its tenant. An answer of 500 or more rolls
    /// it back.
    pub(crate) async fn serve(
        &self,
        scope: &TenantScope,
        request: Request,
        next: Next,
    ) -> laravel::Result<Response> {
        let mut tx = self.enter(scope).await?;
        let work = tx.scope(async move |_tx| Ok(next.run(request).await));
        let response = db::using_connection(self.connection.as_str(), work).await?;
        if response.status().is_server_error() {
            tx.rollback().await?;
        } else {
            tx.commit().await?;
        }
        Ok(response)
    }

    /// The known ways in which the login could reach rows without a tenant, one line each: its own
    /// powers, tables without the tenant policy, `SECURITY DEFINER` functions that it may execute,
    /// and foreign keys that can cross tenants. Empty when none is found. It does not look at the
    /// objects of extensions; ADR-0014 lists what else is not covered. The first [`run`](Self::run) of a process checks this and refuses
    /// while there is a problem; run it in a test too, so a new table is noticed before a release.
    ///
    /// # Errors
    ///
    /// [`SharedDatabaseError::Engine`], [`SharedDatabaseError::ReadEndpoint`], or a database error.
    pub async fn problems(&self) -> laravel::Result<Vec<String>> {
        let rows = self
            .connection()?
            .query(sql::PROBLEMS)
            .bind(sql::CONDITION)
            .use_write_connection()
            .select()
            .await?;
        let mut problems = Vec::new();
        for row in &rows {
            let problem: String = row.try_get("problem")?;
            let object: String = row.try_get("object")?;
            if problem != "unprotected" || !self.common.contains(&object) {
                problems.push(sql::explain(&problem, &object));
            }
        }
        Ok(problems)
    }

    /// The connection, when it is PostgreSQL and reads go to the checked writer too. A query outside
    /// a transaction would use the `read` endpoint (`acquire_in`, `src/db/connection.rs:122`).
    fn connection(&self) -> laravel::Result<Connection> {
        let connection = db::connection(self.connection.as_str())?;
        postgres_only(connection.driver())?;
        if connection.configuration().read.is_some() {
            return Err(SharedDatabaseError::ReadEndpoint.into());
        }
        Ok(connection)
    }

    /// A transaction that is set to the tenant of `scope`. A refusal drops the transaction, and with
    /// it the connection, so a setting that was left on it is gone too.
    async fn enter(&self, scope: &TenantScope) -> laravel::Result<Transaction<'static>> {
        if !scope.is_shared() {
            return Err(SharedDatabaseError::NotShared.into());
        }
        let connection = self.connection()?;
        let nested = connection.in_transaction();
        if !nested && !self.checked.load(Ordering::Acquire) {
            let problems = self.problems().await?;
            if !problems.is_empty() {
                return Err(SharedDatabaseError::NotProtected(problems).into());
            }
            self.checked.store(true, Ordering::Release);
        }
        let tenant = scope.tenant_id().as_str();
        let mut tx = connection.begin().await?;
        let answer = tx
            .query(sql::ENTER)
            .bind(tenant)
            .bind(if nested { tenant } else { "" })
            .scalar::<String>()
            .await?;
        entered(answer.as_deref(), tenant)?;
        Ok(tx)
    }
}

/// Puts `table` under row-level security for `login`, the role that the shared connection logs in
/// with. Call it in the migration that creates the table, which must run as another role, the owner:
///
/// ```ignore
/// pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
///     tx.schema()
///         .create("orders", |table| {
///             table.id();
///             table.string("tenant_id").length(64);
///             table.string("title");
///             table.index(["tenant_id", "id"]);
///         })
///         .await?;
///     protect_table(tx, "orders", "app_shared").await
/// }
/// ```
///
/// The table needs a `tenant_id` column of type `text` or `varchar` without `NULL`s. The column gets
/// the current tenant as its default, so an insert may leave it out. It is safe to run twice.
///
/// # Errors
///
/// An invalid name, [`SharedDatabaseError::Engine`] for another engine, or a database error.
pub async fn protect_table(
    tx: &mut Transaction<'_>,
    table: &str,
    login: &str,
) -> laravel::Result<()> {
    postgres_only(tx.driver())?;
    for statement in sql::protect(table, login)? {
        tx.query(AssertSqlSafe(statement)).unprepared().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
