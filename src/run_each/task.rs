//! What a task gets, and how it says that it failed.

use std::sync::{Arc, Mutex, PoisonError};

use crate::middleware::TenantContext;
use crate::scope::TenantScope;

/// Lines of output kept per tenant.
const MAX_LINES: usize = 100;
/// Characters kept of an output line or a failure message.
const MAX_CHARS: usize = 500;

/// Text without control characters, cut to [`MAX_CHARS`].
pub(crate) fn clean(text: &str) -> String {
    text.chars()
        .take(MAX_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// The tenant a task runs for. While the task runs, its tenant's connection is the default
/// database connection.
#[derive(Debug)]
pub struct TenantRun {
    context: TenantContext,
    scope: TenantScope,
    connection: String,
    output: Arc<Mutex<Vec<String>>>,
}

impl TenantRun {
    pub(super) fn new(
        context: TenantContext,
        scope: TenantScope,
        connection: String,
        output: Arc<Mutex<Vec<String>>>,
    ) -> Self {
        Self {
            context,
            scope,
            connection,
            output,
        }
    }

    /// The tenant's scope, for tenant-owned operations.
    pub fn scope(&self) -> &TenantScope {
        &self.scope
    }

    /// The tenant's context.
    pub fn context(&self) -> &TenantContext {
        &self.context
    }

    /// The name of the tenant's connection, for work the default connection does not reach.
    pub fn connection_name(&self) -> &str {
        &self.connection
    }

    /// Adds a line to this tenant's [`output`](super::TenantOutcome::output). Never write a
    /// credential. Control characters are replaced; at most 100 lines are kept.
    pub fn line(&self, text: impl AsRef<str>) {
        let mut output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
        if output.len() < MAX_LINES {
            output.push(clean(text.as_ref()));
        }
    }
}

/// Why a task failed for its tenant.
///
/// An error converted with `?` is passed to the application's error reporter, and the run's report
/// only says that the task failed: a database error can quote data. To show a reason, make the
/// failure with [`new`](Self::new).
#[derive(Debug)]
pub struct TaskFailure {
    pub(super) message: String,
    pub(super) cause: Option<laravel::Error>,
}

/// The message of a failure whose cause is only reported.
pub(super) const TASK_FAILED: &str = "the task failed";

impl TaskFailure {
    /// A failure with a message that is safe to show: no credential, no row data.
    pub fn new(safe_message: impl AsRef<str>) -> Self {
        Self {
            message: clean(safe_message.as_ref()),
            cause: None,
        }
    }
}

impl From<laravel::Error> for TaskFailure {
    fn from(cause: laravel::Error) -> Self {
        Self {
            message: TASK_FAILED.to_owned(),
            cause: Some(cause),
        }
    }
}
