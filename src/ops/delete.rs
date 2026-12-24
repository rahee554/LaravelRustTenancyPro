//! Scheduled tenant deletion (OPS-002): a grace period, then a purge that is dry-run by default.
//!
//! `tenant:schedule-drop` only records a purge time; it drops nothing. `tenant:purge-due` lists
//! what is due and, only when told to execute, runs a before-drop hook (a backup) and then the
//! same [`TenantAdmin::drop_tenant`] that `tenant:drop` uses. Every purge re-reads the tenant
//! first: an active tenant is never dropped (its schedule is cancelled), a tenant whose database is
//! the central one is never touched, and a failed hook means that tenant is not dropped. The
//! schedule is read again right before the drop, so a cancel during a long backup still counts.
//!
//! A drop that fails half way may have removed the database already. The backup of a rerun then
//! fails, so that tenant stays until `tenant:drop <id> --confirm=<id>` finishes it; the purge does
//! not guess that a missing backup is fine.

mod backup_hook;
mod error;
#[cfg(feature = "laravel")]
mod sql;

pub use backup_hook::{BackupBeforeDrop, NoBackup};
pub use error::DeleteError;
#[cfg(feature = "laravel")]
pub use sql::{DELETIONS_TABLE, SqlDeletionSchedule};

use crate::backend::{BackendError, BoxFuture};
use crate::ops::admin::{AdminError, TenantAdmin, TenantSummary};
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

    /// Removes the schedule of `id`. Succeeds when there is none.
    fn cancel<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>>;

    /// Every schedule whose purge time is at or before `now`, in any order.
    fn due(&self, now: u64) -> BoxFuture<'_, Result<Vec<ScheduledDeletion>, BackendError>>;
}

/// What runs before a tenant is dropped. A failure stops that tenant's drop.
pub trait BeforeDrop: Send + Sync {
    /// Runs the hook. Returns a note for the report (for example the backup file) or `None`.
    fn before_drop<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>>;
}

/// What happened to one due tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PurgeOutcome {
    /// Dry run: it would be purged with `--execute`.
    WouldPurge,
    /// Dropped. The note is the hook's, if any.
    Purged(Option<String>),
    /// It is active again: not dropped. An execute run also cancels its schedule.
    SkippedActive,
    /// The tenant no longer exists. An execute run also clears its schedule.
    SkippedMissing,
    /// Its database is the central one: never touched.
    SkippedCentral,
    /// Its schedule was cancelled or moved while the purge ran: not dropped.
    SkippedUnscheduled,
    /// The before-drop hook failed: not dropped, still scheduled.
    HookFailed(String),
    /// The drop, or a check before it, failed: still scheduled.
    DropFailed(String),
}

/// One line of the purge report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PurgeEntry {
    /// The tenant.
    pub id: TenantId,
    /// Its purge time.
    pub purge_after: u64,
    /// What happened.
    pub outcome: PurgeOutcome,
}

impl PurgeEntry {
    /// Whether this entry needs the operator's attention (a failure).
    pub fn failed(&self) -> bool {
        matches!(
            self.outcome,
            PurgeOutcome::HookFailed(_) | PurgeOutcome::DropFailed(_)
        )
    }

    /// The console line.
    pub fn line(&self) -> String {
        let id = &self.id;
        match &self.outcome {
            PurgeOutcome::WouldPurge => format!("Would purge: {id}"),
            PurgeOutcome::Purged(None) => format!("Purged: {id}"),
            PurgeOutcome::Purged(Some(n)) => format!("Purged: {id} ({n})"),
            PurgeOutcome::SkippedActive => format!("Skipped: {id} is active"),
            PurgeOutcome::SkippedMissing => format!("Skipped: {id} no longer exists"),
            PurgeOutcome::SkippedCentral => format!("Skipped: {id} uses the central database"),
            PurgeOutcome::SkippedUnscheduled => {
                format!("Skipped: {id} is no longer scheduled for now")
            }
            PurgeOutcome::HookFailed(e) => format!(
                "Failed: {id} not dropped, hook failed: {e}. If an earlier drop already removed \
                 its database, finish with `tenant:drop {id} --confirm={id}`"
            ),
            PurgeOutcome::DropFailed(e) => format!("Failed: {id} drop failed: {e}"),
        }
    }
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
pub async fn cancel_deletion(
    admin: &dyn TenantAdmin,
    schedule: &dyn DeletionSchedule,
    id: &str,
) -> Result<(), DeleteError> {
    let id = TenantId::new(id).map_err(AdminError::from)?;
    if admin.find(&id).await.map_err(AdminError::from)?.is_none() {
        return Err(AdminError::Unknown(id.to_string()).into());
    }
    schedule.cancel(&id).await?;
    Ok(())
}

/// `tenant:purge-due [--execute]`: reports what is due. Without `execute` each due tenant is only
/// read and nothing is written. With it, each is re-read, checked, passed through `hook`, checked
/// again and dropped; one tenant's failure does not stop the others. Output is sorted by tenant id.
///
/// Each tenant actually dropped sends [`TenantDropped`](crate::lifecycle::TenantDropped) (id and
/// its status when dropped) through `lifecycle::fire` (`laravel` feature only). The request cache
/// is not touched: the [`TenantRegistry`](crate::registry::TenantRegistry) lives in the
/// application's resolution middleware, so the caller must call `registry().invalidate_tenant`
/// for every [`PurgeOutcome::Purged`] entry.
pub async fn purge_due(
    admin: &dyn TenantAdmin,
    schedule: &dyn DeletionSchedule,
    hook: &dyn BeforeDrop,
    now: u64,
    execute: bool,
) -> Result<Vec<PurgeEntry>, DeleteError> {
    let mut due = schedule.due(now).await?;
    due.sort_by(|a, b| a.id.cmp(&b.id));
    let mut out = Vec::new();
    for item in due {
        let outcome = if execute {
            purge_one(admin, schedule, hook, &item.id, now).await
        } else {
            match check(admin, &item.id).await {
                Ok(_) => PurgeOutcome::WouldPurge,
                Err(skipped) => skipped,
            }
        };
        out.push(PurgeEntry {
            id: item.id,
            purge_after: item.purge_after,
            outcome,
        });
    }
    Ok(out)
}

/// The tenant, or why it is not dropped. Writes nothing.
async fn check(admin: &dyn TenantAdmin, id: &TenantId) -> Result<TenantSummary, PurgeOutcome> {
    let tenant = match admin.find(id).await {
        Ok(Some(tenant)) => tenant,
        Ok(None) => return Err(PurgeOutcome::SkippedMissing),
        Err(e) => return Err(PurgeOutcome::DropFailed(e.to_string())),
    };
    if tenant.status.is_servable() {
        return Err(PurgeOutcome::SkippedActive);
    }
    if is_central(admin, &tenant.database) {
        return Err(PurgeOutcome::SkippedCentral);
    }
    Ok(tenant)
}

/// Reads the schedule again: the due list may be hours old when many tenants are backed up.
async fn still_due(
    schedule: &dyn DeletionSchedule,
    id: &TenantId,
    now: u64,
) -> Result<(), PurgeOutcome> {
    match schedule.due(now).await {
        Ok(due) if due.iter().any(|item| item.id == *id) => Ok(()),
        Ok(_) => Err(PurgeOutcome::SkippedUnscheduled),
        Err(e) => Err(PurgeOutcome::DropFailed(e.to_string())),
    }
}

async fn purge_one(
    admin: &dyn TenantAdmin,
    schedule: &dyn DeletionSchedule,
    hook: &dyn BeforeDrop,
    id: &TenantId,
    now: u64,
) -> PurgeOutcome {
    if let Err(outcome) = still_due(schedule, id, now).await {
        return outcome;
    }
    let tenant = match check(admin, id).await {
        Ok(tenant) => tenant,
        Err(skipped @ (PurgeOutcome::SkippedActive | PurgeOutcome::SkippedMissing)) => {
            return match schedule.cancel(id).await {
                Ok(()) => skipped,
                Err(e) => PurgeOutcome::DropFailed(format!(
                    "not dropped (active or gone), but its schedule could not be removed: {e}"
                )),
            };
        }
        Err(outcome) => return outcome,
    };
    let note = match hook.before_drop(id, &tenant.database).await {
        Ok(note) => note,
        Err(e) => return PurgeOutcome::HookFailed(e.to_string()),
    };
    if let Err(outcome) = still_due(schedule, id, now).await {
        return outcome;
    }
    if let Err(e) = admin.drop_tenant(id, &tenant.database).await {
        return PurgeOutcome::DropFailed(e.to_string());
    }
    #[cfg(feature = "laravel")]
    let _ = crate::lifecycle::fire(crate::lifecycle::TenantDropped::new(id, tenant.status)).await;
    let note = match schedule.cancel(id).await {
        Ok(()) => note,
        Err(_) => Some("schedule entry remains".to_owned()),
    };
    PurgeOutcome::Purged(note)
}

#[cfg(test)]
mod tests;
