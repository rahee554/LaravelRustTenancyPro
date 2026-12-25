//! Scheduled tenant deletion (OPS-002): a grace period, then a purge that is dry-run by default.
//!
//! `tenant:schedule-drop` only records a purge time; it drops nothing. `tenant:purge-due` lists
//! what is due and, only when told to execute, runs a before-drop hook (a backup) and then the
//! same [`TenantAdmin::drop_tenant`] that `tenant:drop` uses. Every purge re-reads the tenant
//! first: an active tenant is never dropped (its schedule is cancelled), a tenant whose database is
//! the central one is never touched, and a failed hook means that tenant is not dropped. The
//! schedule is read again right before the drop, so a cancel during a long backup still counts, and
//! with the package's own table and MySQL admin once more inside the drop's transaction.
//!
//! A drop that fails half way may have removed the database already. The backup of a rerun then
//! fails, so that tenant stays until `tenant:drop <id> --confirm=<id> --now --no-backup` finishes it;
//! the purge does not guess that a missing backup is fine.

mod backup_hook;
mod error;
mod now;
mod purge;
mod report;
#[cfg(feature = "laravel")]
mod sql;
mod stop_hook;

pub use backup_hook::{BackupBeforeDrop, NoBackup};
pub use error::DeleteError;
pub use now::drop_now;
#[cfg(feature = "laravel")]
pub(crate) use now::drop_or_give_up;
pub use purge::purge_due;
pub use report::{PurgeEntry, PurgeOutcome};
#[cfg(feature = "laravel")]
pub use sql::{DELETIONS_TABLE, SqlDeletionSchedule};
pub use stop_hook::StopBeforeDrop;

use crate::backend::{BackendError, BoxFuture};
use crate::ops::admin::{AdminError, TenantAdmin};
use crate::tenant::{DatabaseName, TenantId};

/// Seconds in a day.
pub const SECS_PER_DAY: u64 = 86_400;
/// The default grace period in days.
pub const DEFAULT_GRACE_DAYS: u32 = 30;
/// The longest grace period accepted, in days.
pub const MAX_GRACE_DAYS: u32 = 3650;

/// A tenant waiting for its purge time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledDeletion {
    /// The tenant.
    pub id: TenantId,
    /// Unix seconds after which it may be purged.
    pub purge_after: u64,
}

/// Where scheduled deletions are kept, next to the central `tenants` table: `SqlDeletionSchedule`
/// (feature `laravel`), or the application's own. Scheduling must never touch a tenant database, and
/// a schedule must not outlive its tenant's record: a new tenant under the same id would be due.
/// Activating a tenant must also end its schedule, or a later suspension could be purged with no
/// grace: `ops::admin::set_status` does that for the package's table only.
pub trait DeletionSchedule: Send + Sync {
    /// Records (or moves) the purge time of `id`.
    fn schedule<'a>(
        &'a self,
        id: &'a TenantId,
        purge_after: u64,
    ) -> BoxFuture<'a, Result<(), BackendError>>;

    /// Removes the schedule of `id`. Succeeds when there is none. It must wait for a drop that
    /// already holds the tenant's record, so that [`cancel_deletion`] sees how that drop ended.
    fn cancel<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>>;

    /// Every schedule whose purge time is at or before `now`, in any order.
    fn due(&self, now: u64) -> BoxFuture<'_, Result<Vec<ScheduledDeletion>, BackendError>>;

    /// Whether the schedules are rows of the package's `tenant_deletions` table in the database
    /// that holds the `tenants` table. The purge then uses [`TenantAdmin::drop_due_tenant`].
    fn in_central_table(&self) -> bool {
        false
    }
}

/// What runs before a tenant is dropped. A failure stops that tenant's drop.
pub trait BeforeDrop: Send + Sync {
    /// Runs the hook. Returns a note for the report (for example the backup file) or `None`.
    fn before_drop<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>>;

    /// Called once when the tenant was dropped, before [`after_drop`](Self::after_drop). Returns more for
    /// the note. It cannot undo the drop, so a failure is told there too.
    #[allow(unused_variables)]
    fn dropped<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Option<String>> {
        Box::pin(async { None })
    }

    /// Called once after every [`before_drop`](Self::before_drop), when the drop has returned or
    /// was not started, also when the hook failed. Lets go of what the hook holds.
    #[allow(unused_variables)]
    fn after_drop(&self, id: &TenantId) {}
}

fn is_central(admin: &dyn TenantAdmin, name: &DatabaseName) -> bool {
    name.as_str().eq_ignore_ascii_case(admin.central_database())
}

/// `tenant:schedule-drop <id> --confirm=<id> [--days=N]`: records a purge time `days` from `now`.
/// Needs the exact confirmation, an existing non-active tenant and a non-central database.
/// Returns the purge time. Drops nothing.
pub async fn schedule_deletion(
    admin: &dyn TenantAdmin,
    schedule: &dyn DeletionSchedule,
    id: &str,
    confirm: Option<&str>,
    days: u32,
    now: u64,
) -> Result<u64, DeleteError> {
    let id = TenantId::new(id).map_err(AdminError::from)?;
    if confirm != Some(id.as_str()) {
        return Err(AdminError::ConfirmationRequired(id.to_string()).into());
    }
    if days == 0 || days > MAX_GRACE_DAYS {
        return Err(DeleteError::BadGrace(days));
    }
    let tenant = admin
        .find(&id)
        .await
        .map_err(AdminError::from)?
        .ok_or_else(|| AdminError::Unknown(id.to_string()))?;
    if tenant.status.is_servable() {
        return Err(AdminError::Active(id.to_string()).into());
    }
    if is_central(admin, &tenant.database) {
        return Err(AdminError::DatabaseInUse(tenant.database.as_str().to_owned()).into());
    }
    let purge_after = now.saturating_add(u64::from(days) * SECS_PER_DAY);
    schedule.schedule(&id, purge_after).await?;
    // An activation between the check and the save did not see this schedule: take it back.
    let now = admin.find(&id).await.map_err(AdminError::from)?;
    if now.is_some_and(|tenant| tenant.status.is_servable()) {
        schedule.cancel(&id).await?;
        return Err(AdminError::Active(id.to_string()).into());
    }
    Ok(purge_after)
}

/// `tenant:schedule-drop <id> --cancel`: removes a schedule. Needs no confirmation: it only
/// restores the default of "not deleted".
///
/// A drop that already holds the tenant's row is waited for, and when it removed the tenant this
/// returns [`AdminError::Unknown`], never success. With the package's own table and
/// `MysqlTenantAdmin` a purge reads the schedule again under that lock, so a tenant is not dropped
/// once this returned `Ok`. With another [`DeletionSchedule`], or a [`TenantAdmin`] that keeps the
/// default [`drop_due_tenant`](TenantAdmin::drop_due_tenant), one window stays open: a purge that
/// has read the schedule for the last time but has not locked the row yet still drops the tenant.
/// Check there with `tenant:show` when a purge may have been running.
pub async fn cancel_deletion(
    admin: &dyn TenantAdmin,
    schedule: &dyn DeletionSchedule,
    id: &str,
) -> Result<(), DeleteError> {
    let id = TenantId::new(id).map_err(AdminError::from)?;
    must_exist(admin, &id).await?;
    schedule.cancel(&id).await?;
    must_exist(admin, &id).await
}

async fn must_exist(admin: &dyn TenantAdmin, id: &TenantId) -> Result<(), DeleteError> {
    match admin.find(id).await.map_err(AdminError::from)? {
        Some(_) => Ok(()),
        None => Err(AdminError::Unknown(id.to_string()).into()),
    }
}

#[cfg(test)]
mod tests;
