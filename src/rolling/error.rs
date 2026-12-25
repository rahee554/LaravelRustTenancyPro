//! Why a rollout command was refused or could not go on.

use std::fmt;

use super::RolloutState;
use crate::backend::BackendError;

/// Why a rollout could not be started, changed or worked on. No credential is carried.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RolloutError {
    /// Another rollout is not finished: only one runs at a time, so two never work on one tenant.
    Unfinished,
    /// No rollout was ever started.
    NoRollout,
    /// The rollout's state does not allow it.
    Refused {
        /// What was asked for, such as `pause`.
        action: &'static str,
        /// The rollout's state.
        state: RolloutState,
    },
    /// Another process works on the rollout. If that process was killed, this ends after so many
    /// seconds.
    Busy(u64),
    /// Another process took the rollout over, because this one did not report in time.
    TakenOver,
    /// The central database has no active tenant.
    NoTenants,
    /// A named canary tenant does not exist or is not active.
    BadCanary(String),
    /// No tenant failed or was skipped.
    NothingToRetry,
    /// Called inside one tenant's request, job or task.
    InsideTenant,
    /// The central database or the system's randomness failed.
    Store(BackendError),
}

impl RolloutError {
    pub(super) fn store(cause: impl fmt::Display) -> Self {
        Self::Store(BackendError::new(format!(
            "reading or saving the rollout failed: {cause}"
        )))
    }
}

impl fmt::Display for RolloutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unfinished => f.write_str(
                "refusing: another rollout is not finished, and only one runs at a time; see \
                 `tenant:rollout status`",
            ),
            Self::NoRollout => f.write_str("there is no rollout yet"),
            Self::Refused { action, state } => {
                write!(f, "refusing to {action}: the last rollout is {state}")
            }
            Self::Busy(seconds) => write!(
                f,
                "refusing: another process is working on the rollout; if it was killed, try again \
                 in {seconds} seconds"
            ),
            Self::TakenOver => f.write_str(
                "stopped: another process took the rollout over because this one did not report in \
                 time",
            ),
            Self::NoTenants => f.write_str("refusing: there is no active tenant to migrate"),
            Self::BadCanary(id) => write!(
                f,
                "refusing: the canary tenant `{}` does not exist or is not active",
                id.escape_default()
            ),
            Self::NothingToRetry => f.write_str(
                "nothing to retry: no tenant of the last rollout failed or was skipped; start a \
                 new rollout instead",
            ),
            Self::InsideTenant => {
                f.write_str("refusing to work on a rollout from inside one tenant's context")
            }
            Self::Store(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for RolloutError {}
