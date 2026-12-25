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
