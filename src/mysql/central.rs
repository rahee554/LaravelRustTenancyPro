//! Access to the central connection and shared error mapping.

use std::fmt::Display;

use laravel::db::{self, Connection};

use crate::backend::{BackendError, BackendResult};

use super::row::{TenantRow, row_from};

/// The central connection, registered under `name` in the framework's `DatabaseManager`. Must run
/// inside the application.
pub(super) fn connection(name: &str) -> BackendResult<Connection> {
    db::connection(name).map_err(|e| fail("central database connection is unavailable", e))
}

/// A backend error: a fixed context plus the framework's message. The SQL this crate sends holds no
/// password (see `sql.rs`) and connections use typed options, so the message holds no credential.
pub(super) fn fail(context: &str, cause: impl Display) -> BackendError {
    BackendError::new(format!("{context}: {cause}"))
}

/// One tenant's `tenants` row, or `None`.
pub(super) async fn fetch_row(conn: &Connection, id: &str) -> BackendResult<Option<TenantRow>> {
    let sql = format!("SELECT {} FROM tenants WHERE id = ?", TenantRow::COLUMNS);
    let row = conn
        .query(db::AssertSqlSafe(sql))
        .bind(id)
        .use_write_connection()
        .select_one()
        .await
        .map_err(|e| fail("reading the tenant failed", e))?;
    row.map(|r| row_from(&r).map_err(|e| fail("reading the tenant failed", e)))
        .transpose()
}
