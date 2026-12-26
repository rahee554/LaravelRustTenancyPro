//! `tenant:drop`: database first, then the record, in one central transaction.
//!
//! The central transaction holds a row lock on the tenant while the database and its user are
//! dropped (on a detached connection, so the DDL's implicit commit cannot end the lock). Any
//! failure rolls back the delete and leaves the record, so a retry finds the tenant and finishes
//! the job. Both DDL statements use `IF EXISTS`, so a retry after a half-finished drop succeeds.
//!
//! Everything that decides what is dropped is read from the locked row: the database it names, the
//! server it lives on (the admin connection's or a trusted registered one, H1) and the exact account
//! `tenant:create` made for it, user and host (M2).

use laravel::db::AssertSqlSafe;

use crate::backend::{BackendError, BackendResult};
use crate::database_mode::DatabaseMode;
use crate::ops::admin::DueDrop;
use crate::tenant::{DatabaseName, TenantId, TenantStatus};

use crate::mysql::account::{DbHost, DbUser, tenant_user_name, tenant_user_twin};
use crate::mysql::central::{connection, fail, fetch_row};
use crate::mysql::engine::ensure_mysql;
use crate::mysql::row::{TenantRow, row_from};
use crate::mysql::settings::MysqlSettings;
use crate::mysql::sql;
use crate::mysql::user::{AccountAdmin, drop_user};

use super::endpoint::{ServerEndpoint, ensure_same_server};
use super::guard::RESERVED;
use super::mark;
use super::target::target_of;

/// Whether the stored account is one of the two names generated for `database`: the one
/// `tenant:create` makes, or its rotation twin. Only those are dropped with the database; an
/// operator-supplied user is left alone.
pub(super) fn is_generated_user(database: &DatabaseName, stored: Option<&str>) -> Option<DbUser> {
    [tenant_user_name(database), tenant_user_twin(database)]
        .into_iter()
        .find(|generated| stored == Some(generated.as_str()))
}

/// The account to drop with the database: the generated user at the host stored when it was made.
/// A row without a stored host has no account of ours (an operator-supplied user, even one named
/// like the generated user, is never dropped). A stored host that is not valid is refused.
pub(super) fn generated_account(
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

/// `true` when this call removed the record, `false` when it was already gone.
pub(super) async fn drop_tenant(
    settings: &MysqlSettings,
    id: &TenantId,
    database: &DatabaseName,
) -> BackendResult<bool> {
    let done = drop_locked(settings, id, database, None).await?;
    Ok(done == DueDrop::Dropped)
}

/// [`drop_tenant`] for a purge: only while the tenant's `tenant_deletions` row is due at `now`.
/// `cancel` and `schedule` lock the tenant's record first too, so either they are done before this
/// reads the row, or they wait and find the tenant gone.
pub(super) async fn drop_due_tenant(
    settings: &MysqlSettings,
    id: &TenantId,
    database: &DatabaseName,
    now: u64,
) -> BackendResult<DueDrop> {
    drop_locked(settings, id, database, Some(now)).await
}

/// Whether a `purge_after` as stored (`None`: no row) is due at `now`. A negative time is not one
/// the package wrote, so nothing is dropped on it.
fn is_due(purge_after: Option<i64>, now: u64) -> bool {
    purge_after
        .and_then(|at| u64::try_from(at).ok())
        .is_some_and(|at| at <= now)
}

async fn drop_locked(
    settings: &MysqlSettings,
    id: &TenantId,
    database: &DatabaseName,
    due_at: Option<u64>,
) -> BackendResult<DueDrop> {
    if database
        .as_str()
        .eq_ignore_ascii_case(&settings.central_database)
    {
        return Err(BackendError::new("refusing: that is the central database"));
    }
    let central = connection(&settings.central_connection)?;
    // Already gone: a previous attempt finished. Nothing left to do.
    let Some(stored) = fetch_row(&central, id.as_str()).await? else {
        return Ok(DueDrop::Gone);
    };
    // The server is chosen before the lock; `plan_drop` checks the locked row names the same one.
    let target = target_of(settings, &stored).await?;
    let select = format!(
        "SELECT {} FROM tenants WHERE id = ? FOR UPDATE",
        TenantRow::COLUMNS
    );
    let admin = target.connect(settings)?;
    if let Err(refused) = target.confirm(&admin).await {
        admin.close().await;
        return Err(refused);
    }
    let outcome = central
        .transaction(async |tx| {
            let row = tx
                .query(AssertSqlSafe(select.as_str()))
                .bind(id.as_str())
                .select_one()
                .await?;
            // Already gone: a previous attempt finished. Nothing left to do.
            let Some(row) = row else {
                return Ok(DueDrop::Gone);
            };
            if let Some(now) = due_at {
                let scheduled = tx
                    .query(
                        "SELECT purge_after FROM tenant_deletions WHERE tenant_id = ? FOR UPDATE",
                    )
                    .bind(id.as_str())
                    .select_one()
                    .await?;
                let at = scheduled.map(|s| s.try_get::<i64>("purge_after"));
                if !is_due(at.transpose()?, now) {
                    return Ok(DueDrop::NotDue);
                }
            }
            let row = row_from(&row)?;
            let stage = tx
                .query("SELECT provisioning FROM tenants WHERE id = ?")
                .bind(id.as_str())
                .select_one()
                .await?;
            let stage = stage.map(|s| s.try_get::<i64>("provisioning"));
            // The create stopped before it recorded a database of its own: one of this name is
            // somebody else's, or the empty one it was about to record. Only the row goes.
            let stage = stage.transpose()?;
            let foreign = stage == Some(RESERVED);
            // A create that stopped between making the database and marking it.
            let unmarked = stage.is_some_and(|stage| stage != 0);
            check_and_drop(
                settings,
                &row,
                database,
                &target.endpoint,
                async |db, account| {
                    if !foreign {
                        mark::refuse_other(&admin, id, db, unmarked).await?;
                    }
                    drop_what_it_made(&admin, id, db, account, foreign).await
                },
            )
            .await?;
            tx.query("DELETE FROM tenants WHERE id = ?")
                .bind(id.as_str())
                .delete()
                .await
                .map_err(|e| fail("deleting the tenant record failed", e))?;
            Ok(DueDrop::Dropped)
        })
        .await;
    admin.close().await;
    outcome.map_err(|e| BackendError::new(e.to_string()))
}

/// The second half of `drop_tenant`, after the row is locked: the tenant is on MySQL or MariaDB
/// ([`ensure_mysql`]), the checks of [`plan_drop`] (H1, M2),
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
    ensure_mysql(row.engine().map_err(|e| fail("refusing", e))?).await?;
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

/// [`drop_database_and_user`], unless the tenant made no database of its own (`foreign`).
async fn drop_what_it_made(
    admin: &impl AccountAdmin,
    id: &TenantId,
    database: &DatabaseName,
    account: Option<&(DbUser, DbHost)>,
    foreign: bool,
) -> BackendResult<()> {
    if foreign {
        tracing::warn!(target: "tenancy_pro::admin", tenant = id.as_str(),
            "the unfinished tenant recorded no database of its own, so a database of that name \
             stays");
        return Ok(());
    }
    drop_database_and_user(admin, database, account).await
}

/// The DDL `drop_tenant` sends: `DROP DATABASE IF EXISTS`, then `DROP USER IF EXISTS` for the one
/// stored account (M2), never an account at any other host. Generic over [`AccountAdmin`] so the
/// tests record the exact statements.
pub(super) async fn drop_database_and_user(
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
    // What a rotation left behind.
    for user in [tenant_user_name(database), tenant_user_twin(database)] {
        for host in admin.owned_hosts(&user, database).await? {
            drop_user(admin, &user, &host).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod account_tests;
#[cfg(test)]
mod tests;
