//! [`SqlMaintenanceStore`]: the `tenancy_maintenance` table on a named central connection.
//!
//! Plain bound SQL that MySQL, MariaDB, PostgreSQL and SQLite all accept (no backticks, no
//! dialect upsert). Reads use the writer, so a change is seen at once. A row the crate did not
//! write (a key or message that does not check) fails the whole load: the request path then answers
//! 503 rather than guessing. Errors name the step, never the row's values.

use laravel::db::{Connection, Row};

use super::{MaintenanceScope, MaintenanceSnapshot, MaintenanceState, MaintenanceStore};
use crate::backend::{BackendError, BackendResult, BoxFuture};

/// The central table that holds maintenance entries.
pub const MAINTENANCE_TABLE: &str = "tenancy_maintenance";

const SELECT: &str = "SELECT scope, message, retry_after, started_at FROM tenancy_maintenance";
/// Binds: message, retry after, started at, scope.
const UPDATE: &str = "UPDATE tenancy_maintenance SET message = ?, retry_after = ?, started_at = ? \
    WHERE scope = ?";
/// Binds: scope, message, retry after, started at.
const INSERT: &str = "INSERT INTO tenancy_maintenance (scope, message, retry_after, started_at) \
    VALUES (?, ?, ?, ?)";
/// Binds: scope.
const DELETE: &str = "DELETE FROM tenancy_maintenance WHERE scope = ?";

/// Maintenance entries in the central database, through the registered framework connection
/// named at construction (the central one).
#[derive(Debug, Clone)]
pub struct SqlMaintenanceStore {
    connection: String,
}

impl SqlMaintenanceStore {
    /// Uses the framework connection `connection`, which must reach the central database.
    pub fn new(connection: impl Into<String>) -> Self {
        Self {
            connection: connection.into(),
        }
    }

    fn connection(&self) -> BackendResult<Connection> {
        laravel::db::connection(&self.connection)
            .map_err(|e| failed("the central database connection is unavailable", e))
    }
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

impl MaintenanceStore for SqlMaintenanceStore {
    fn load(&self) -> BoxFuture<'_, BackendResult<MaintenanceSnapshot>> {
        Box::pin(async move {
            let rows = self
                .connection()?
                .query(SELECT)
                .use_write_connection()
                .select()
                .await
                .map_err(|e| failed("reading maintenance entries failed", e))?;
            let entries = rows.iter().map(decode).collect::<BackendResult<Vec<_>>>()?;
            Ok(MaintenanceSnapshot::from_entries(entries))
        })
    }

    fn put<'a>(
        &'a self,
        scope: &'a MaintenanceScope,
        state: &'a MaintenanceState,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let key = scope.key();
            let retry_after = state.retry_after_seconds.map(column).transpose()?;
            let started_at = column(state.started_at)?;
            let updated = conn
                .query(UPDATE)
                .bind(state.message.as_deref())
                .bind(retry_after)
                .bind(started_at)
                .bind(key.as_str())
                .update()
                .await
                .map_err(|e| failed("saving the maintenance entry failed", e))?;
            if updated == 0 {
                // No row yet. A concurrent insert of the same scope fails on the primary key and
                // is reported, never merged.
                conn.query(INSERT)
                    .bind(key.as_str())
                    .bind(state.message.as_deref())
                    .bind(retry_after)
                    .bind(started_at)
                    .insert()
                    .await
                    .map_err(|e| failed("saving the maintenance entry failed", e))?;
            }
            Ok(())
        })
    }

    fn remove<'a>(&'a self, scope: &'a MaintenanceScope) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async move {
            let removed = self
                .connection()?
                .query(DELETE)
                .bind(scope.key().as_str())
                .delete()
                .await
                .map_err(|e| failed("removing the maintenance entry failed", e))?;
            Ok(removed > 0)
        })
    }
}
