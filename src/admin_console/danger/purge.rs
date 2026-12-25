//! Deleting the tenants whose grace period is over: the dry run of `tenant:purge-due`, and the
//! schedule narrowed to one entry of it.

use super::deletion::schedule;
use super::seen;
use crate::admin_console::registry::{self, TenantRow};
use crate::backend::{BackendError, BoxFuture};
use crate::ops::admin::TenantAdmin;
use crate::ops::delete::{
    DeletionSchedule, NoBackup, PurgeEntry, PurgeOutcome, ScheduledDeletion, purge_due,
};
use crate::tenant::TenantId;

/// Most tenants one run deletes; the page shows as many.
pub(crate) const MOST: usize = 100;

pub(crate) struct Due {
    pub(crate) tenant: TenantRow,
    pub(crate) purge_after: u64,
}

pub(crate) struct Plan {
    pub(crate) due: Vec<Due>,
    /// Due by the clock, but left alone: a sentence for each.
    pub(crate) skipped: Vec<String>,
    /// How many more are due after the first [`MOST`].
    pub(crate) more: usize,
    pub(crate) seen: String,
}

/// A database name, short enough for a job's options beside a tenant's id and a time.
pub(crate) fn short(database: &str) -> String {
    seen([database]).chars().take(16).collect()
}

/// The dry run at `now`. It writes nothing.
pub(crate) async fn plan(
    conn: &laravel::db::Connection,
    admin: &dyn TenantAdmin,
    now: u64,
) -> laravel::Result<Plan> {
    let schedule = schedule().await?;
    let entries = purge_due(admin, &*schedule, &NoBackup, now, false)
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let (due, skipped): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|entry| entry.outcome == PurgeOutcome::WouldPurge);
    let more = due.len().saturating_sub(MOST);
    let due: Vec<_> = due.into_iter().take(MOST).collect();
    let ids: Vec<String> = due.iter().map(|entry| entry.id.to_string()).collect();
    let mut rows = registry::by_ids(conn, &ids).await?;
    let mut skipped: Vec<String> = skipped.iter().map(why).collect();
    let mut found = Vec::with_capacity(due.len());
    for entry in due {
        match rows.remove(entry.id.as_str()) {
            Some(tenant) => found.push(Due {
                tenant,
                purge_after: entry.purge_after,
            }),
            // Removed since the dry run read it.
            None => skipped.push(format!("{} no longer exists.", entry.id)),
        }
    }
    let mut parts = Vec::new();
    for Due {
        tenant,
        purge_after,
    } in &found
    {
        parts.extend([
            tenant.id.clone(),
            tenant.status.clone(),
            tenant.database.clone().unwrap_or_default(),
            purge_after.to_string(),
        ]);
    }
    parts.push(more.to_string());
    Ok(Plan {
        seen: seen(parts.iter().map(String::as_str)),
        due: found,
        skipped,
        more,
    })
}

/// Why it is left alone. The store's own words are not repeated.
fn why(entry: &PurgeEntry) -> String {
    let id = &entry.id;
    match entry.outcome {
        PurgeOutcome::SkippedActive => format!("{id} is active again."),
        PurgeOutcome::SkippedMissing => format!("{id} no longer exists."),
        PurgeOutcome::SkippedCentral => format!("{id} uses the central database."),
        _ => format!("{id} could not be read."),
    }
}

/// The schedule with one entry in it: this tenant, due at exactly the time that was shown. A
/// deletion that was cancelled or moved is not in it.
pub(crate) struct Only<'a> {
    pub(crate) inner: &'a dyn DeletionSchedule,
    pub(crate) id: &'a TenantId,
    pub(crate) purge_after: u64,
}

impl DeletionSchedule for Only<'_> {
    fn schedule<'a>(
        &'a self,
        id: &'a TenantId,
        purge_after: u64,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        self.inner.schedule(id, purge_after)
    }

    fn cancel<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
        self.inner.cancel(id)
    }

    fn due(&self, now: u64) -> BoxFuture<'_, Result<Vec<ScheduledDeletion>, BackendError>> {
        Box::pin(async move {
            let mut all = self.inner.due(now).await?;
            all.retain(|entry| entry.id == *self.id && entry.purge_after == self.purge_after);
            Ok(all)
        })
    }

    fn in_central_table(&self) -> bool {
        self.inner.in_central_table()
    }
}
