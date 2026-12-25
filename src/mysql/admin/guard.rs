//! Checks every admin step repeats against the stored row before it touches the admin server.
//!
//! The row, not the command line, says where a tenant lives: a resumed `tenant:create` may be run
//! with other flags than the first run. So each step that sends an admin statement reads the row
//! and takes its server from [`target_of`]: MySQL or MariaDB, on the admin connection's server or
//! a trusted registered one (H1).

use laravel::db::AssertSqlSafe;

use crate::backend::{BackendError, BackendResult};
use crate::ops::admin::NewTenant;
use crate::tenant::{DatabaseName, TenantId};

use crate::mysql::central::{connection, fail, fetch_row};
use crate::mysql::row::{TenantRow, row_from};
use crate::mysql::settings::MysqlSettings;

use super::target::{AdminTarget, target_of};

/// `tenants.provisioning` while a create runs: the row is reserved, the database not yet made.
pub(super) const RESERVED: i64 = 1;
/// `tenants.provisioning` once this create has made the database. A resumed create adopts an
/// existing database only in this state (security review L8).
pub(super) const DATABASE_MADE: i64 = 2;

/// The server of the tenant being created, after its row is checked: it names `new.database`, and
/// its server is one the admin steps may use.
pub(super) async fn creating(
    settings: &MysqlSettings,
    new: &NewTenant,
) -> BackendResult<AdminTarget> {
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
    target_of(settings, &row).await
}

/// Refuses unless the tenant row that names `database` lives on the admin server. A database no
/// row names is refused too: every admin step of ADR-0008 runs after `reserve`.
pub(super) async fn database_on_admin_server(
    settings: &MysqlSettings,
    database: &DatabaseName,
) -> BackendResult<AdminTarget> {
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
    target_of(settings, &row).await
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
