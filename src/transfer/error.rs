//! Why a transfer stopped. The texts name tables and columns, never a value or a server's own text.

use std::fmt;

use super::row::Refused;

/// Why rows were not transferred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TransferError {
    /// The data or the schema cannot be carried over, or a check after the copy failed.
    Refused(String),
    /// A database did not do `.0`. The driver's text goes to the log only.
    Failed(String),
    /// The caller's stop flag was set.
    Stopped,
}

impl fmt::Display for TransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(why) => f.write_str(why),
            Self::Failed(what) => write!(f, "{what} failed; the cause is in the log"),
            Self::Stopped => f.write_str("stopped on request"),
        }
    }
}

impl std::error::Error for TransferError {}

impl From<Refused> for TransferError {
    fn from(refused: Refused) -> Self {
        Self::Refused(refused.to_string())
    }
}

pub(crate) type TransferResult<T = ()> = Result<T, TransferError>;

/// The error for a statement that failed while doing `what`. Only the kind of failure is logged: a
/// server's message may repeat a row's values.
pub(crate) fn failed(what: impl Into<String>) -> impl FnOnce(laravel::Error) -> TransferError {
    let what = what.into();
    move |error| {
        let code = error
            .downcast_ref::<laravel::db::DatabaseError>()
            .and_then(laravel::db::DatabaseError::as_server_error)
            .map(|server| (server.code.clone(), server.mysql_errno));
        tracing::error!(?code, what, "a database statement of a tenant move failed");
        TransferError::Failed(what)
    }
}

pub(crate) fn refused(why: impl Into<String>) -> TransferError {
    TransferError::Refused(why.into())
}
