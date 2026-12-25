//! The mark while a restore replaces the data, as SQL for the tools and transactions of the restore.
//!
//! The mark is about the database, not about its data, so no backup holds it, and a dump that names
//! [`MARK_TABLE`] is refused. A restore writes it itself:
//!
//! - **MySQL and MariaDB** load a dump in many steps. [`begin`] runs before the first table is dropped
//!   and changes the mark into "a restore for this tenant is not finished" (the row [`UNFINISHED`]).
//!   The table is neither dropped nor loaded, so this stays when the load fails, is cancelled or its
//!   process is killed, until [`end`] runs after a complete load. Requests and jobs refuse such a
//!   database; only a restore of the same tenant goes on with it.
//! - **PostgreSQL** moves the earlier data, its mark with it, to another schema first. While that is
//!   there, its mark counts ([`super::read_mark`]). [`take_over`] writes the new mark in the
//!   transaction that ends the restore.
//! - **SQLite** gets the mark in the checked copy, before that replaces the data in one transaction
//!   (`crate::sqlite::mark`).
//!
//! All of them run after the database was found to be the tenant's own, so the mark of another tenant
//! is never changed here, with `--force` neither.

use super::MARK_TABLE;
use crate::tenant::TenantId;

/// The id of the row that is the mark.
pub(crate) const MARKED: i64 = 1;

/// The id the row has while a restore is not finished.
pub(crate) const UNFINISHED: i64 = 2;

/// The columns of [`MARK_TABLE`], on every engine.
pub(crate) const COLUMNS: &str =
    "(id BIGINT NOT NULL PRIMARY KEY, tenant_id VARCHAR(64) NOT NULL)";

/// MySQL: before the first change. A [`TenantId`] holds no quote. Cut off between two of these,
/// the database still has its data, and one of the two rows.
pub(crate) fn begin(tenant: &TenantId) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {MARK_TABLE} {COLUMNS}; \
         REPLACE INTO {MARK_TABLE} (id, tenant_id) VALUES ({UNFINISHED}, '{}'); \
         DELETE FROM {MARK_TABLE} WHERE id = {MARKED};",
        tenant.as_str()
    )
}

/// MySQL: after the whole dump was loaded.
pub(crate) fn end() -> String {
    format!("UPDATE {MARK_TABLE} SET id = {MARKED} WHERE id = {UNFINISHED};")
}

/// PostgreSQL: the statements that mark the restored schema, for the transaction that drops the
/// earlier data. What an archive brought under this name is dropped, never written to: a trigger
/// or rule on it would run with the rights of this login. `schema` is a checked identifier.
#[cfg(feature = "postgres")]
pub(crate) fn take_over(schema: &str, tenant: &TenantId) -> Vec<String> {
    let table = format!("\"{schema}\".\"{MARK_TABLE}\"");
    vec![
        format!("DROP TABLE IF EXISTS {table}"),
        format!("CREATE TABLE {table} {COLUMNS}"),
        format!(
            "INSERT INTO {table} (id, tenant_id) VALUES ({MARKED}, '{}')",
            tenant.as_str()
        ),
    ]
}
