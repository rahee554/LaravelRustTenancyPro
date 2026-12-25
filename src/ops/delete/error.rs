//! Why a deletion command refused or failed.

use std::fmt;

use crate::backend::BackendError;
use crate::ops::admin::AdminError;

/// Why a scheduled-deletion command refused or failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum DeleteError {
    /// A refusal or failure shared with the admin commands.
    Admin(AdminError),
    /// The schedule store failed.
    Schedule(BackendError),
    /// The grace period is zero or longer than the maximum.
    BadGrace(u32),
    /// The drop failed, perhaps half way. The tenant's record is kept, so it can be repeated.
    DropFailed {
        /// The tenant.
        id: String,
        /// Why.
        cause: String,
    },
    /// What must run before the drop (a backup) failed, so nothing was dropped.
    NotDropped {
        /// The tenant.
        id: String,
        /// Why.
        cause: String,
    },
}

impl fmt::Display for DeleteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Admin(e) => write!(f, "{e}"),
            Self::Schedule(e) => write!(f, "{e}"),
            Self::BadGrace(d) => write!(
                f,
                "grace period of {d} days is out of range (1 to {})",
                super::MAX_GRACE_DAYS
            ),
            Self::DropFailed { id, cause } => write!(
                f,
                "{cause}\nNext: run `{}`; it is safe to repeat and finishes what remains.",
                crate::ops::admin::give_up_command(id)
            ),
            Self::NotDropped { id, cause } => write!(
                f,
                "tenant `{id}` was not dropped, because the backup before it failed: {cause}. When \
                 its database is already gone, or its creation never finished, there is nothing to \
                 back up: `{}`",
                crate::ops::admin::give_up_command(id)
            ),
        }
    }
}

impl std::error::Error for DeleteError {}

impl From<AdminError> for DeleteError {
    fn from(e: AdminError) -> Self {
        Self::Admin(e)
    }
}

impl From<BackendError> for DeleteError {
    fn from(e: BackendError) -> Self {
        Self::Schedule(e)
    }
}
