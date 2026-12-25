//! What a purge reports for each due tenant.

use crate::tenant::TenantId;

/// What happened to one due tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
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
                 its database, finish with `{}`",
                crate::ops::admin::give_up_command(id.as_str())
            ),
            PurgeOutcome::DropFailed(e) => format!("Failed: {id} drop failed: {e}"),
        }
    }
}
