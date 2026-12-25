//! `tenant:purge-due`: drops the tenants whose grace period is over.

use super::{BeforeDrop, DeleteError, DeletionSchedule, PurgeEntry, PurgeOutcome, is_central};
use crate::ops::admin::{DueDrop, TenantAdmin, TenantSummary};
use crate::tenant::TenantId;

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
    let mut dropped = back_up_and_drop(admin, schedule, hook, &tenant, now).await;
    if let Ok(note) = &mut dropped {
        *note = with_more(note.take(), hook, id).await;
    }
    // The drop has returned: whatever the hook holds (the tenant's lock) is free again.
    hook.after_drop(id);
    let note = match dropped {
        Ok(note) => note,
        Err(outcome) => return outcome,
    };
    #[cfg(feature = "laravel")]
    let _ = crate::lifecycle::fire(crate::lifecycle::TenantDropped::new(id, tenant.status)).await;
    let note = match schedule.cancel(id).await {
        Ok(()) => note,
        Err(_) => {
            let remains = "schedule entry remains";
            Some(note.map_or_else(|| remains.to_owned(), |note| format!("{note}; {remains}")))
        }
    };
    PurgeOutcome::Purged(note)
}

/// `note`, and what the hook does and says after the drop.
pub(super) async fn with_more(
    note: Option<String>,
    hook: &dyn BeforeDrop,
    id: &TenantId,
) -> Option<String> {
    let Some(more) = hook.dropped(id).await else {
        return note;
    };
    Some(match note {
        Some(note) => format!("{note}; {more}"),
        None => more,
    })
}

/// The hook, one more look at the schedule, and the drop. Returns the hook's note.
async fn back_up_and_drop(
    admin: &dyn TenantAdmin,
    schedule: &dyn DeletionSchedule,
    hook: &dyn BeforeDrop,
    tenant: &TenantSummary,
    now: u64,
) -> Result<Option<String>, PurgeOutcome> {
    let (id, database) = (&tenant.id, &tenant.database);
    let note = hook
        .before_drop(id, database)
        .await
        .map_err(|e| PurgeOutcome::HookFailed(e.to_string()))?;
    still_due(schedule, id, now).await?;
    let done = if schedule.in_central_table() {
        admin.drop_due_tenant(id, database, now).await
    } else {
        admin.drop_tenant(id, database).await.map(|dropped| {
            if dropped {
                DueDrop::Dropped
            } else {
                DueDrop::Gone
            }
        })
    };
    match done {
        Ok(DueDrop::Dropped) => Ok(note),
        // Another run dropped it meanwhile, and reported it.
        Ok(DueDrop::Gone) => Err(PurgeOutcome::SkippedMissing),
        Ok(DueDrop::NotDue) => Err(PurgeOutcome::SkippedUnscheduled),
        Err(e) => Err(PurgeOutcome::DropFailed(e.to_string())),
    }
}
