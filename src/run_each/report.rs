//! What a run reports: one outcome per tenant, progress events, cancellation and errors.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::tenant::TenantId;

/// Why a tenant's task did not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SkipReason {
    /// The tenant's status is inactive.
    Inactive,
    /// The tenant's status is suspended.
    Suspended,
    /// The tenant's status is blocked.
    Blocked,
    /// The tenant, or every tenant, is in maintenance.
    Maintenance,
    /// The run stopped before this tenant's turn.
    NotStarted,
}

impl fmt::Display for SkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Inactive => "inactive",
            Self::Suspended => "suspended",
            Self::Blocked => "blocked",
            Self::Maintenance => "in maintenance",
            Self::NotStarted => "not started",
        })
    }
}

/// What happened to one tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TenantResult {
    /// The task succeeded.
    Ok,
    /// The task, or getting the tenant's connection, failed. The text is safe to show: a fixed
    /// message, or one the task made with [`TaskFailure::new`](super::TaskFailure::new).
    Failed(String),
    /// The task did not run.
    Skipped(SkipReason),
}

/// One tenant's line in a [`RunReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantOutcome {
    /// The tenant.
    pub tenant: TenantId,
    /// What happened.
    pub result: TenantResult,
    /// What the task wrote with [`TenantRun::line`](super::TenantRun::line).
    pub output: Vec<String>,
}

impl TenantOutcome {
    pub(super) fn new(tenant: TenantId, result: TenantResult) -> Self {
        Self {
            tenant,
            result,
            output: Vec::new(),
        }
    }

    pub(super) fn skipped(tenant: TenantId, reason: SkipReason) -> Self {
        Self::new(tenant, TenantResult::Skipped(reason))
    }
}

/// Why a run stopped starting tenants. Unless every tenant was named, tenants of pages not yet
/// read have no outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// A tenant failed and `stop_on_failure` is set.
    Failure,
    /// The [`CancelToken`] was cancelled.
    Cancelled,
}

/// The outcomes of a run, in the order the tenants finished.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunReport {
    /// One entry per tenant the run looked at.
    pub outcomes: Vec<TenantOutcome>,
    /// Set when the run stopped early.
    pub stopped: Option<StopReason>,
}

impl RunReport {
    /// How many tenants succeeded.
    pub fn succeeded(&self) -> usize {
        self.count(|r| matches!(r, TenantResult::Ok))
    }

    /// How many tenants failed.
    pub fn failed(&self) -> usize {
        self.count(|r| matches!(r, TenantResult::Failed(_)))
    }

    /// How many tenants were skipped.
    pub fn skipped(&self) -> usize {
        self.count(|r| matches!(r, TenantResult::Skipped(_)))
    }

    /// What happened to `tenant`, when the run looked at it.
    pub fn result_of(&self, tenant: &str) -> Option<&TenantResult> {
        self.outcomes
            .iter()
            .find(|o| o.tenant.as_str() == tenant)
            .map(|o| &o.result)
    }

    fn count(&self, wanted: impl Fn(&TenantResult) -> bool) -> usize {
        self.outcomes.iter().filter(|o| wanted(&o.result)).count()
    }
}

/// Progress of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RunEvent {
    /// The run took this tenant up. It may still be skipped.
    Started(TenantId),
    /// The tenant has its outcome.
    Finished(TenantOutcome),
}

/// Asks a run to start no further tenant. Clones share one flag.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// Cancels every run that holds a clone of this token.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// Whether [`cancel`](Self::cancel) was called.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// A run that could not go on: why, and what had happened to tenants by then. `Debug` and
/// `Display` print no task output and no database message.
#[derive(Clone, PartialEq, Eq)]
pub struct RunFailure {
    error: RunError,
    report: RunReport,
}

impl RunFailure {
    pub(super) fn new(error: RunError, report: RunReport) -> Self {
        Self { error, report }
    }

    pub(super) fn before_start(error: RunError) -> Self {
        Self::new(error, RunReport::default())
    }

    /// Why the run broke off.
    pub fn error(&self) -> &RunError {
        &self.error
    }

    /// The outcomes up to then; empty when the run was refused before it started.
    pub fn report(&self) -> &RunReport {
        &self.report
    }

    /// The reason and the report.
    pub fn into_parts(self) -> (RunError, RunReport) {
        (self.error, self.report)
    }
}

impl fmt::Debug for RunFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunFailure")
            .field("error", &self.error)
            .field("outcomes", &self.report.outcomes.len())
            .finish_non_exhaustive()
    }
}

impl fmt::Display for RunFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.error)?;
        match self.report.outcomes.len() {
            0 => Ok(()),
            n => write!(f, " (the run broke off; {n} tenants have an outcome)"),
        }
    }
}

impl std::error::Error for RunFailure {}

/// Why a run could not go on. No database message and no credential is carried.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RunError {
    /// Called inside one tenant's request, job or run.
    InsideTenant,
    /// A named tenant does not exist.
    UnknownTenant(TenantId),
    /// A named tenant could not be looked up.
    Lookup(TenantId),
    /// The list of tenants could not be read, or is not usable.
    Source,
    /// The maintenance entries could not be read.
    Maintenance,
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InsideTenant => {
                f.write_str("refusing to run over tenants from inside one tenant's context")
            }
            Self::UnknownTenant(id) => write!(f, "unknown tenant `{id}`; nothing was run"),
            Self::Lookup(id) => write!(f, "lookup of tenant `{id}` failed; nothing was run"),
            Self::Source => f.write_str("the list of tenants could not be read"),
            Self::Maintenance => f.write_str("the maintenance entries could not be read"),
        }
    }
}

impl std::error::Error for RunError {}
