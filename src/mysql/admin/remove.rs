//! `tenant:drop`: database first, then the record, in one central transaction.
//!
//! The central transaction holds a row lock on the tenant while the database and its user are
//! dropped (on a detached connection, so the DDL's implicit commit cannot end the lock). Any
//! failure rolls back the delete and leaves the record, so a retry finds the tenant and finishes
//! the job. Both DDL statements use `IF EXISTS`, so a retry after a half-finished drop succeeds.
//!
//! Everything that decides what is dropped is read from the locked row: the database it names, the
//! server it lives on (which must be the admin connection's, H1) and the exact account
//! `tenant:create` made for it, user and host (M2).

use laravel::db::AssertSqlSafe;

use crate::backend::{BackendError, BackendResult};
use crate::database_mode::DatabaseMode;
use crate::tenant::{DatabaseName, TenantId, TenantStatus};

use crate::mysql::account::{DbHost, DbUser, tenant_user_name};
use crate::mysql::central::{connection, fail};
use crate::mysql::row::{TenantRow, row_from};
use crate::mysql::settings::MysqlSettings;
use crate::mysql::sql;
use crate::mysql::user::{AccountAdmin, detached, drop_user};

use super::endpoint::{ServerEndpoint, admin_endpoint, ensure_same_server};

/// Whether the stored account is the one `tenant:create` generates for `database`. Only that
/// account is dropped with the database; an operator-supplied user is left alone.
pub(super) fn is_generated_user(database: &DatabaseName, stored: Option<&str>) -> Option<DbUser> {
    let generated = tenant_user_name(database);
    (stored == Some(generated.as_str())).then_some(generated)
}

/// The account to drop with the database: the generated user at the host stored when it was made.
/// A row without a stored host has no account of ours (an operator-supplied user, even one named
/// like the generated user, is never dropped). A stored host that is not valid is refused.
fn generated_account(
    database: &DatabaseName,
    user: Option<&str>,
    host: Option<&str>,
) -> BackendResult<Option<(DbUser, DbHost)>> {
    let (Some(user), Some(host)) = (is_generated_user(database, user), host) else {
        return Ok(None);
    };
    let host = DbHost::new(host)
        .map_err(|_| BackendError::new("refusing: the stored database user host is invalid"))?;
    Ok(Some((user, host)))
}

pub(super) async fn drop_tenant(
    settings: &MysqlSettings,
    id: &TenantId,
    database: &DatabaseName,
) -> BackendResult<()> {
    if database
        .as_str()
        .eq_ignore_ascii_case(&settings.central_database)
    {
        return Err(BackendError::new("refusing: that is the central database"));
    }
    let admin_server = admin_endpoint(settings)?;
    let select = format!(
        "SELECT {} FROM tenants WHERE id = ? FOR UPDATE",
        TenantRow::COLUMNS
    );
    let central = connection(&settings.central_connection)?;
    let admin = detached(&settings.admin_connection)?;
    let outcome = central
        .transaction(async |tx| {
            let row = tx
                .query(AssertSqlSafe(select.as_str()))
                .bind(id.as_str())
                .select_one()
                .await?;
            // Already gone: a previous attempt finished. Nothing left to do.
            let Some(row) = row else { return Ok(()) };
            let row = row_from(&row)?;
            check_and_drop(
                settings,
                &row,
                database,
                &admin_server,
                async |db, account| drop_database_and_user(&admin, db, account).await,
            )
            .await?;
            tx.query("DELETE FROM tenants WHERE id = ?")
                .bind(id.as_str())
                .delete()
                .await
                .map_err(|e| fail("deleting the tenant record failed", e))?;
            Ok(())
        })
        .await;
    admin.close().await;
    outcome.map_err(|e| BackendError::new(e.to_string()))
}

/// The second half of `drop_tenant`, after the row is locked: the checks of [`plan_drop`] (H1, M2),
/// and only when they all pass, `drop` with the database and the account to remove. `drop_tenant`
/// passes the real DDL on the admin connection; the tests pass a recorder, so the refusal is proven
/// without a server.
async fn check_and_drop(
    settings: &MysqlSettings,
    row: &TenantRow,
    database: &DatabaseName,
    admin_server: &ServerEndpoint,
    drop: impl AsyncFnOnce(&DatabaseName, Option<&(DbUser, DbHost)>) -> BackendResult<()>,
) -> BackendResult<()> {
    let account = plan_drop(settings, row, database, admin_server)?;
    drop(database, account.as_ref()).await
}

/// The checks on the locked row, and the account to drop. Nothing is sent to the admin server
/// unless all of them pass.
fn plan_drop(
    settings: &MysqlSettings,
    row: &TenantRow,
    database: &DatabaseName,
    admin: &ServerEndpoint,
) -> BackendResult<Option<(DbUser, DbHost)>> {
    guard(&row.status, row.mode.as_deref())?;
    if !row
        .database
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case(database.as_str()))
    {
        return Err(BackendError::new(
            "refusing: the tenant row names another database",
        ));
    }
    let server = row.server(settings).map_err(|e| fail("refusing", e))?;
    ensure_same_server(admin, &server)?;
    generated_account(database, row.username.as_deref(), row.user_host.as_deref())
}

/// The checks that must hold inside the transaction (the command layer's own are advisory).
fn guard(status: &str, mode: Option<&str>) -> BackendResult<()> {
    if status
        .parse::<TenantStatus>()
        .is_ok_and(TenantStatus::is_servable)
    {
        return Err(BackendError::new("refusing: the tenant is active"));
    }
    if mode.and_then(|m| m.parse::<DatabaseMode>().ok()) != Some(DatabaseMode::Dedicated) {
        return Err(BackendError::new(
            "refusing: only a dedicated-mode tenant can be dropped here (default-mode rows are not deleted yet)",
        ));
    }
    Ok(())
}

/// The DDL `drop_tenant` sends: `DROP DATABASE IF EXISTS`, then `DROP USER IF EXISTS` for the one
/// stored account (M2), never an account at any other host. Generic over [`AccountAdmin`] so the
/// tests record the exact statements.
async fn drop_database_and_user(
    admin: &impl AccountAdmin,
    database: &DatabaseName,
    account: Option<&(DbUser, DbHost)>,
) -> BackendResult<()> {
    admin
        .execute(sql::drop_database(database))
        .await
        .map_err(|e| {
            fail(
                "dropping the tenant database failed (step 1 of 2; the record is kept)",
                e,
            )
        })?;
    if let Some((user, host)) = account {
        drop_user(admin, user, host).await.map_err(|e| {
            BackendError::new(format!(
                "the database was dropped but its user was not (step 1 of 2; the record is kept): {e}"
            ))
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod account_tests;
#[cfg(test)]
mod tests;
