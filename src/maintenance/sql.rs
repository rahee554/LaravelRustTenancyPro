//! [`SqlMaintenanceStore`]: the `tenancy_maintenance` table on a named central connection.
//!
//! Plain bound SQL that MySQL, MariaDB, PostgreSQL and SQLite all accept (no backticks, no
//! dialect upsert). Statements with values go through `db::query!`, which writes each driver's own
//! placeholders: `Connection::query` sends its text as it is, and PostgreSQL refuses `?`
//! (`laravel-rust-database-0.5.0/src/db/connection.rs:311-318`).
//!
//! Every write may run twice: outside a transaction the framework replays a query once when the
//! connection is lost (`src/db/query.rs:342-343`). [`put`](MaintenanceStore::put) gives the same
//! entry either way. A replayed [`remove`](MaintenanceStore::remove) can answer `false` although
//! the first attempt removed the entry; the scope is out of maintenance in both cases.
//!
//! Reads use the writer, so a change is seen at once. A row the crate did not
//! write (a key or message that does not check) fails the whole load: the request path then answers
//! 503 rather than guessing. Errors name the step, never the row's values.

use laravel::db::{self, Connection, DatabaseError, Row};

use super::{MaintenanceScope, MaintenanceSnapshot, MaintenanceState, MaintenanceStore};
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::request_path::central_name;

/// The central table that holds maintenance entries.
pub const MAINTENANCE_TABLE: &str = "tenancy_maintenance";

const SELECT: &str = "SELECT scope, message, retry_after, started_at FROM tenancy_maintenance";

/// Maintenance entries in the central database, through the registered framework connection
/// named at construction (the central one).
#[derive(Debug, Clone)]
pub struct SqlMaintenanceStore {
    /// `None`: the application's central connection, see [`of_application`](Self::of_application).
    connection: Option<String>,
}

impl SqlMaintenanceStore {
    /// Uses the framework connection `connection`, which must reach the central database.
    pub fn new(connection: impl Into<String>) -> Self {
        Self {
            connection: Some(connection.into()),
        }
    }

    /// The store `TenancyServiceProvider` uses when the application gave it none: on the central
    /// connection of the registered tenancy stack, or else the application's default.
    ///
    /// Without the table nothing is in maintenance: the application has not run the package's
    /// central migrations, so nothing can start it there either. Every other failure to read is
    /// an error, also a login that may not read the table.
    pub(crate) const fn of_application() -> Self {
        Self { connection: None }
    }

    async fn connection(&self) -> BackendResult<Connection> {
        let unavailable =
            |e: laravel::Error| failed("the central database connection is unavailable", e);
        match &self.connection {
            Some(name) => db::connection(name),
            None => db::connection(&central_name().await.map_err(unavailable)?),
        }
        .map_err(unavailable)
    }
}

/// Whether the statement failed because `table` does not exist.
pub(crate) fn no_table(error: &laravel::Error, table: &str) -> bool {
    let Some(error) = error.downcast_ref::<DatabaseError>() else {
        return false;
    };
    let server = error.as_server_error();
    let code = server.and_then(|server| server.code.as_deref());
    let errno = server.and_then(|server| server.mysql_errno);
    code == Some("42P01")
        || errno == Some(1146)
        || error
            .to_string()
            .contains(&format!("no such table: {table}"))
}

/// A database failure. The framework's message holds no credential (bound values, typed options).
fn failed(context: &str, cause: impl std::fmt::Display) -> BackendError {
    BackendError::new(format!("{context}: {cause}"))
}

fn invalid_row() -> BackendError {
    BackendError::new("the maintenance table has an invalid row")
}

fn decode(row: &Row) -> BackendResult<(MaintenanceScope, MaintenanceState)> {
    let read = |e| failed("reading maintenance entries failed", e);
    let scope: String = row.try_get("scope").map_err(read)?;
    let message: Option<String> = row.try_get("message").map_err(read)?;
    let retry_after: Option<i64> = row.try_get("retry_after").map_err(read)?;
    let started_at: i64 = row.try_get("started_at").map_err(read)?;
    let scope = MaintenanceScope::from_key(&scope).map_err(|_| invalid_row())?;
    let retry_after = retry_after
        .map(u64::try_from)
        .transpose()
        .map_err(|_| invalid_row())?;
    let started_at = u64::try_from(started_at).map_err(|_| invalid_row())?;
    let state =
        MaintenanceState::new(message, retry_after, started_at).map_err(|_| invalid_row())?;
    Ok((scope, state))
}

/// A `u64` the checks already bounded, as the signed column type every dialect has.
fn column(value: u64) -> BackendResult<i64> {
    i64::try_from(value).map_err(|_| BackendError::new("a maintenance value is out of range"))
}

/// Rewrites the row of scope `key`. MySQL counts only changed rows, so 0 means no row or a row that
/// already holds these values.
async fn update(
    conn: &Connection,
    key: &str,
    message: Option<&str>,
    retry_after: Option<i64>,
    started_at: i64,
) -> laravel::Result<u64> {
    db::query!(
        conn,
        "UPDATE tenancy_maintenance SET message = {message}, retry_after = {retry_after}, \
         started_at = {started_at} WHERE scope = {key}"
    )
    .update()
    .await
}

async fn insert(
    conn: &Connection,
    key: &str,
    message: Option<&str>,
    retry_after: Option<i64>,
    started_at: i64,
) -> laravel::Result<()> {
    db::query!(
        conn,
        "INSERT INTO tenancy_maintenance (scope, message, retry_after, started_at) \
         VALUES ({key}, {message}, {retry_after}, {started_at})"
    )
    .insert()
    .await
    .map(|_| ())
}

impl MaintenanceStore for SqlMaintenanceStore {
    fn knows_moves(&self) -> bool {
        true
    }

    fn load(&self) -> BoxFuture<'_, BackendResult<MaintenanceSnapshot>> {
        Box::pin(async move {
            let conn = self.connection().await?;
            let rows = match conn.query(SELECT).use_write_connection().select().await {
                Err(error) if self.connection.is_none() && no_table(&error, MAINTENANCE_TABLE) => {
                    Vec::new()
                }
                rows => rows.map_err(|e| failed("reading maintenance entries failed", e))?,
            };
            let entries = rows.iter().map(decode).collect::<BackendResult<Vec<_>>>()?;
            // After the entries: a move changes the record first and ends its maintenance later, so
            // who sees no entry here sees the move.
            let moved = crate::moves::guard::moved_lately(&conn)
                .await
                .map_err(|e| failed("reading the journal of moves failed", e))?;
            Ok(MaintenanceSnapshot::from_entries(entries).with_moved(moved))
        })
    }

    fn put<'a>(
        &'a self,
        scope: &'a MaintenanceScope,
        state: &'a MaintenanceState,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let conn = self.connection().await?;
            let key = scope.key();
            let message = state.message.as_deref();
            let retry_after = state.retry_after_seconds.map(column).transpose()?;
            let started_at = column(state.started_at)?;
            let save = |e: laravel::Error| failed("saving the maintenance entry failed", e);
            let updated = update(&conn, &key, message, retry_after, started_at)
                .await
                .map_err(save)?;
            if updated > 0 {
                return Ok(());
            }
            match insert(&conn, &key, message, retry_after, started_at).await {
                Ok(()) => Ok(()),
                // The row is there after all: it already held these values, a replayed insert, or
                // another process was first. The last write wins.
                Err(e) if db::is_unique_violation(&e) => {
                    update(&conn, &key, message, retry_after, started_at)
                        .await
                        .map(|_| ())
                        .map_err(save)
                }
                Err(e) => Err(save(e)),
            }
        })
    }

    fn remove<'a>(&'a self, scope: &'a MaintenanceScope) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async move {
            let conn = self.connection().await?;
            let key = scope.key();
            let removed = db::query!(conn, "DELETE FROM tenancy_maintenance WHERE scope = {key}")
                .delete()
                .await;
            match removed {
                Err(error) if self.connection.is_none() && no_table(&error, MAINTENANCE_TABLE) => {
                    Ok(false)
                }
                removed => removed
                    .map(|rows| rows > 0)
                    .map_err(|e| failed("removing the maintenance entry failed", e)),
            }
        })
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use laravel::config::database::{ConnectionConfig, SqliteOptions};

    use super::*;

    fn app() -> laravel::Application {
        let path = std::env::temp_dir().join(format!("tp_maint_sql_{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_config(move |config, _| {
                let options = SqliteOptions::new().filename(&path).create_if_missing(true);
                config
                    .database
                    .connections
                    .insert("central".into(), ConnectionConfig::sqlite(options));
                config.database.default = "central".into();
            })
            .create()
    }

    /// An `UPDATE` that counts 0 for a row that is there, as MySQL answers a replayed one, must
    /// not turn a saved entry into an error. A trigger makes SQLite count 0.
    #[laravel::test]
    async fn saving_an_entry_that_is_already_there_succeeds_when_the_update_counts_zero() {
        app()
            .scope(async || {
                let conn = db::connection("central").unwrap();
                conn.query(
                    "CREATE TABLE tenancy_maintenance (scope VARCHAR(80) NOT NULL PRIMARY KEY, \
                     message TEXT NULL, retry_after BIGINT NULL, started_at BIGINT NOT NULL)",
                )
                .statement()
                .await
                .unwrap();
                let store = SqlMaintenanceStore::new("central");
                let scope = MaintenanceScope::AllTenants;
                let state = MaintenanceState::new(Some("Upgrading".into()), None, 100).unwrap();
                store.put(&scope, &state).await.unwrap();

                conn.query(
                    "CREATE TRIGGER uncounted BEFORE UPDATE ON tenancy_maintenance \
                     BEGIN SELECT RAISE(IGNORE); END",
                )
                .statement()
                .await
                .unwrap();
                store.put(&scope, &state).await.expect("already saved");
                let snapshot = store.load().await.unwrap();
                assert_eq!(snapshot.get(&scope), Some(&state));
                assert_eq!(snapshot.entries().count(), 1);
            })
            .await;
    }
}
