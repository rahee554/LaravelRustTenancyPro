//! How a move is done, who can stop it and who hears how far it is.

use std::path::PathBuf;
use std::time::Duration;

use crate::ops::backup::StopFlag;
use crate::transfer::run::Choices;
use crate::transfer::{TransferProgress, ZeroDates};

/// Tables that hold sessions, caches, queued jobs and login tokens. [`copy`](super::copy) leaves them empty: a
/// copy that ran the original's queued jobs, or accepted its sessions, would act for it.
pub const NOT_COPIED: [&str; 9] = [
    "sessions",
    "cache",
    "cache_locks",
    "jobs",
    "job_batches",
    "failed_jobs",
    "password_reset_tokens",
    "personal_access_tokens",
    "telescope_entries",
];

/// How a move is done. The defaults are right for most tenants.
#[derive(Debug, Clone)]
pub struct MoveOptions {
    /// Tables that stay as the migrations make them.
    pub skip_tables: Vec<String>,
    /// For [`copy`](super::copy): also the rows of the [`NOT_COPIED`] tables.
    pub all_rows: bool,
    /// For [`copy`](super::copy): also the original's stored files, `storage/tenants/<id>/files`.
    /// Files on S3 or on another disk are not reached.
    pub with_files: bool,
    /// Write `NULL` for MySQL's zero dates (`0000-00-00`), where the column allows it. Otherwise
    /// they are refused.
    pub zero_dates_as_null: bool,
    /// How long running requests get to end once the tenant is in maintenance.
    pub drain: Duration,
    /// For [`discard_old`](super::discard_old): remove the old database although something wrote to it after the move.
    pub discard_changed: bool,
    /// Take a move over from a run that has not reported for this many seconds; `None` is two
    /// minutes. Only a test that has killed the other run itself has a reason to set it.
    #[doc(hidden)]
    pub dead_after: Option<i64>,
}

impl Default for MoveOptions {
    fn default() -> Self {
        Self {
            skip_tables: Vec::new(),
            all_rows: false,
            with_files: false,
            zero_dates_as_null: false,
            drain: Duration::from_secs(35),
            discard_changed: false,
            dead_after: None,
        }
    }
}

impl MoveOptions {
    pub(super) fn choices(&self) -> Choices {
        Choices {
            skip: self.skip_tables.clone(),
            zero_dates: if self.zero_dates_as_null {
                ZeroDates::Null
            } else {
                ZeroDates::Refuse
            },
        }
    }
}

/// What a move is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MoveProgress {
    /// The step that begins.
    Step(&'static str),
    /// Rows of one table.
    Rows(TransferProgress),
    /// The backup that was written before the kept database is removed.
    BackedUp(PathBuf),
}

/// Who can stop a move and who hears how far it is.
pub struct Control<'a> {
    /// Ends the move early. Before the switch everything is undone; after it the move is finished.
    pub stop: StopFlag,
    /// Called with every step and about every thousand rows. It must not block.
    pub tell: &'a (dyn Fn(MoveProgress) + Send + Sync),
}

fn silent(_: MoveProgress) {}

impl Default for Control<'_> {
    fn default() -> Self {
        Self {
            stop: StopFlag::default(),
            tell: &silent,
        }
    }
}
