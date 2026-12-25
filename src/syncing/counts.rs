//! What a run may do, and what it did to one tenant's rows.

use std::fmt;

use super::decide::Action;

/// What a run may do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncOptions {
    /// Delete the rows the sync inserted that are no longer chosen.
    pub delete: bool,
    /// Count what would happen and write nothing.
    pub dry_run: bool,
}

/// What happened, or would happen, to one tenant's rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncCounts {
    /// Rows added.
    pub inserted: u64,
    /// Rows overwritten with the central values.
    pub updated: u64,
    /// Rows that were up to date.
    pub unchanged: u64,
    /// Rows removed.
    pub deleted: u64,
    /// Rows the sync inserted that are no longer chosen and were kept.
    pub stale: u64,
    /// Rows the sync did not write that are in the way and were left alone.
    pub conflicts: u64,
}

impl fmt::Display for SyncCounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "inserted {}, updated {}, unchanged {}, deleted {}, stale {}, conflicts {}",
            self.inserted, self.updated, self.unchanged, self.deleted, self.stale, self.conflicts
        )
    }
}

impl SyncCounts {
    pub(super) fn add(&mut self, action: Action) {
        let counter = match action {
            Action::Insert => &mut self.inserted,
            Action::Update => &mut self.updated,
            Action::Unchanged => &mut self.unchanged,
            Action::Delete => &mut self.deleted,
            Action::Stale => &mut self.stale,
            Action::Conflict => &mut self.conflicts,
            Action::Forget | Action::Nothing => return,
        };
        *counter += 1;
    }
}
