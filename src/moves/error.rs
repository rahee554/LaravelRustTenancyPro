//! Why a move did not happen. The texts name tenants, tables and engines, never a value, a
//! credential or a server's own words.

use std::fmt;

use crate::backend::BackendError;
use crate::transfer::TransferError;

/// Why a move stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MoveError {
    /// A rule or a check forbids it.
    Refused(String),
    /// A database, a server or the disk did not do what was asked.
    Failed(String),
    /// The caller's stop flag, or `--abort` from elsewhere.
    Stopped(String),
}

/// The result of a move's step.
pub type MoveResult<T = ()> = Result<T, MoveError>;

impl MoveError {
    pub(crate) fn refused(why: impl Into<String>) -> Self {
        Self::Refused(why.into())
    }

    pub(crate) fn failed(what: impl Into<String>) -> Self {
        Self::Failed(what.into())
    }

    /// The same error with what it means for the tenant.
    pub(super) fn and(self, more: &str) -> Self {
        let add = |text: String| format!("{text}; {more}");
        match self {
            Self::Refused(text) => Self::Refused(add(text)),
            Self::Failed(text) => Self::Failed(add(text)),
            Self::Stopped(text) => Self::Stopped(add(text)),
        }
    }
}

impl fmt::Display for MoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(text) | Self::Failed(text) | Self::Stopped(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for MoveError {}

impl From<BackendError> for MoveError {
    fn from(error: BackendError) -> Self {
        Self::Failed(error.to_string())
    }
}

impl From<TransferError> for MoveError {
    fn from(error: TransferError) -> Self {
        let text = error.to_string();
        match error {
            TransferError::Refused(_) => Self::Refused(text),
            TransferError::Failed(_) => Self::Failed(text),
            TransferError::Stopped => Self::Stopped(text),
        }
    }
}
