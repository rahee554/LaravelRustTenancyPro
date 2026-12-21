//! Checks every admin step repeats against the stored row before it touches the admin server.
//!
//! The row, not the command line, says where a tenant lives: a resumed `tenant:create` may be run
//! with other flags than the first run. So each step that sends a statement to the admin
//! connection reads the row and refuses unless its server is the admin connection's (H1).

use laravel::db::AssertSqlSafe;

use crate::backend::{BackendError, BackendResult};
use crate::ops::admin::NewTenant;
use crate::tenant::{DatabaseName, TenantId};

use crate::mysql::central::{connection, fail, fetch_row};
use crate::mysql::row::{TenantRow, row_from};
use crate::mysql::settings::MysqlSettings;

use super::endpoint::{admin_endpoint, ensure_same_server};

/// `tenants.provisioning` while a create runs: the row is reserved, the database not yet made.
pub(super) const RESERVED: i64 = 1;
/// `tenants.provisioning` once this create has made the database. A resumed create adopts an
/// existing database only in this state (security review L8).
pub(super) const DATABASE_MADE: i64 = 2;

/// Refuses unless `row`'s database server is the admin connection's.
pub(super) fn on_admin_server(settings: &MysqlSettings, row: &TenantRow) -> BackendResult<()> {
    let admin = admin_endpoint(settings)?;
    let server = row.server(settings).map_err(|e| fail("refusing", e))?;
    ensure_same_server(&admin, &server)
}

/// The row of the tenant being created, checked: it names `new.database` and lives on the admin
/// server.
pub(super) async fn creating(
    settings: &MysqlSettings,
    new: &NewTenant,
) -> BackendResult<TenantRow> {
    let conn = connection(&settings.central_connection)?;
    let row = fetch_row(&conn, new.id.as_str()).await?.ok_or_else(|| {
        BackendError::new("refusing: the tenant row of this create does not exist")
    })?;
    if !row
        .database
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case(new.database.as_str()))
    {
        return Err(BackendError::new(
            "refusing: the tenant row names another database",
        ));
    }
    on_admin_server(settings, &row)?;
    Ok(row)
}

/// Refuses unless the tenant row that names `database` lives on the admin server. A database no
/// row names is refused too: every admin step of ADR-0008 runs after `reserve`.
pub(super) async fn database_on_admin_server(
    settings: &MysqlSettings,
    database: &DatabaseName,
) -> BackendResult<()> {
    let conn = connection(&settings.central_connection)?;
    let sql = format!(
        "SELECT {} FROM tenants WHERE `database` = ?",
        TenantRow::COLUMNS
    );
    let row = conn
        .query(AssertSqlSafe(sql))
        .bind(database.as_str())
        .use_write_connection()
        .select_one()
        .await
        .map_err(|e| fail("reading the tenant failed", e))?
        .ok_or_else(|| BackendError::new("refusing: no tenant row names this database"))?;
    let row = row_from(&row).map_err(|e| fail("reading the tenant failed", e))?;
    on_admin_server(settings, &row)
}

/// Records that this create made the database (`provisioning` = [`DATABASE_MADE`]), then reads it
/// back. A row already at [`DATABASE_MADE`] (a resumed run that remade a database its own rollback
/// dropped) stays there; a finished row (`0`) is never touched. The read-back does not rely on the
/// affected-rows count, which is 0 when nothing changed.
pub(super) async fn mark_database_made(
    settings: &MysqlSettings,
    new: &NewTenant,
) -> BackendResult<()> {
    let conn = connection(&settings.central_connection)?;
    let sql = format!(
        "UPDATE tenants SET provisioning = {DATABASE_MADE}, updated_at = NOW() \
         WHERE id = ? AND `database` = ? AND provisioning IN ({RESERVED}, {DATABASE_MADE})"
    );
    conn.query(AssertSqlSafe(sql))
        .bind(new.id.as_str())
        .bind(new.database.as_str())
        .update()
        .await
        .map_err(|e| fail("recording the new database failed", e))?;
    if owns_database(settings, &new.id, &new.database).await? {
        Ok(())
    } else {
        Err(BackendError::new(
            "recording the new database failed: the row is not provisioning this database",
        ))
    }
}

/// After a rollback dropped the database: the row no longer owns one, so a later resume never
/// adopts a database of the same name that someone else made in between.
pub(super) async fn unmark_database_made(
    settings: &MysqlSettings,
    database: &DatabaseName,
) -> BackendResult<()> {
    let conn = connection(&settings.central_connection)?;
    let sql = format!(
        "UPDATE tenants SET provisioning = {RESERVED}, updated_at = NOW() \
         WHERE `database` = ? AND provisioning = {DATABASE_MADE}"
    );
    conn.query(AssertSqlSafe(sql))
        .bind(database.as_str())
        .update()
        .await
        .map(|_| ())
        .map_err(|e| fail("the database was dropped but the row still records it", e))
}

/// Whether the provisioning row of `id` records that its own create made `database`.
pub(super) async fn owns_database(
    settings: &MysqlSettings,
    id: &TenantId,
    database: &DatabaseName,
) -> BackendResult<bool> {
    let conn = connection(&settings.central_connection)?;
    let flag = conn
        .query("SELECT provisioning FROM tenants WHERE id = ? AND `database` = ?")
        .bind(id.as_str())
        .bind(database.as_str())
        .use_write_connection()
        .scalar::<i64>()
        .await
        .map_err(|e| fail("reading the provisioning marker failed", e))?;
    Ok(flag == Some(DATABASE_MADE))
}
