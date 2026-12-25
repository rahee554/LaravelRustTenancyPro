//! The states of a rollout and of each tenant in it, and every move between them.
//!
//! Pure functions: no clock, no database. The store writes a state only when one of these functions
//! gave it, so the tests can run every state with every event (`state_tests.rs`).
//!
//! ```text
//! rollout:  running <-> paused            running, paused -> completed | canary_failed
//!           running, paused -> cancelling -> cancelled
//!           completed, canary_failed -> running (retry)
//! tenant:   pending -> running -> done | failed | skipped | gone
//!           running -> pending (its process died)      failed, skipped -> pending (retry)
//! ```

use std::fmt;

/// Where a rollout is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RolloutState {
    /// Tenants may be started.
    Running,
    /// No tenant is started until it is resumed. A tenant that had started is finished.
    Paused,
    /// Cancelled, while the tenants that had started are finished.
    Cancelling,
    /// Every tenant has an outcome.
    Completed,
    /// A canary tenant failed, or none of them was migrated. No other tenant was started.
    CanaryFailed,
    /// Cancelled, and nothing runs any more.
    Cancelled,
}

impl RolloutState {
    pub(crate) const ALL: [Self; 6] = [
        Self::Running,
        Self::Paused,
        Self::Cancelling,
        Self::Completed,
        Self::CanaryFailed,
        Self::Cancelled,
    ];

    /// The text the central table holds.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Cancelling => "cancelling",
            Self::Completed => "completed",
            Self::CanaryFailed => "canary_failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == text)
    }

    /// Whether the rollout is over, so another one may start.
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Completed | Self::CanaryFailed | Self::Cancelled)
    }
}

impl fmt::Display for RolloutState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::CanaryFailed => "stopped at the canary",
            other => other.as_str(),
        })
    }
}

/// What can happen to a rollout. The last three are only raised while no tenant runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RolloutEvent {
    Pause,
    Resume,
    Cancel,
    Retry,
    /// The canary did not prove the migrations.
    CanaryFailed,
    /// Every tenant has an outcome.
    AllDone,
    /// Tenants are left, and none runs.
    Idle,
}

/// The state after `event`, or `None` when it is refused there.
pub(crate) fn next_rollout(state: RolloutState, event: RolloutEvent) -> Option<RolloutState> {
    use RolloutEvent as E;
    use RolloutState as S;
    match (state, event) {
        (S::Running | S::Paused, E::Pause) => Some(S::Paused),
        (S::Running | S::Paused, E::Resume) => Some(S::Running),
        (S::Running | S::Paused | S::Cancelling, E::Cancel) => Some(S::Cancelling),
        (S::Completed | S::CanaryFailed, E::Retry) => Some(S::Running),
        (S::Running | S::Paused, E::CanaryFailed) => Some(S::CanaryFailed),
        (S::Running | S::Paused, E::AllDone) => Some(S::Completed),
        (S::Running | S::Paused, E::Idle) => Some(state),
        (S::Cancelling, E::CanaryFailed | E::AllDone | E::Idle) => Some(S::Cancelled),
        _ => None,
    }
}

/// Where one tenant of a rollout is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TenantState {
    /// Waiting for its turn.
    Pending,
    /// Being migrated.
    Running,
    /// Migrated, or already up to date.
    Done,
    /// Its migration failed.
    Failed,
    /// Not active when its turn came, so not migrated.
    Skipped,
    /// Deleted before or during its turn.
    Gone,
}

impl TenantState {
    pub(crate) const ALL: [Self; 6] = [
        Self::Pending,
        Self::Running,
        Self::Done,
        Self::Failed,
        Self::Skipped,
        Self::Gone,
    ];

    /// The text the central table holds.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Gone => "gone",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == text)
    }
}

/// What can happen to a tenant of a rollout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TenantEvent {
    Claim,
    Migrated,
    Failed,
    NotActive,
    Deleted,
    /// The process that was migrating it died.
    Lost,
    Retry,
}

/// The state after `event`, or `None` when it is refused there.
pub(crate) fn next_tenant(state: TenantState, event: TenantEvent) -> Option<TenantState> {
    use TenantEvent as E;
    use TenantState as S;
    match (state, event) {
        (S::Pending, E::Claim) => Some(S::Running),
        (S::Running, E::Migrated) => Some(S::Done),
        (S::Running, E::Failed) => Some(S::Failed),
        (S::Running, E::NotActive) => Some(S::Skipped),
        (S::Running, E::Deleted) => Some(S::Gone),
        (S::Running, E::Lost) | (S::Failed | S::Skipped, E::Retry) => Some(S::Pending),
        _ => None,
    }
}

/// How many tenants are in each state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counts([u64; TenantState::ALL.len()]);

impl Counts {
    pub(crate) fn of(&self, state: TenantState) -> u64 {
        self.0[state as usize]
    }

    pub(crate) fn add(&mut self, state: TenantState, count: u64) {
        self.0[state as usize] += count;
    }

    fn total(&self) -> u64 {
        self.0.iter().sum()
    }

    /// Every canary that could be migrated was, and at least one was. A canary that was skipped or
    /// deleted proves nothing. No canary at all was the operator's choice.
    fn proven(&self) -> bool {
        let open = self.of(TenantState::Pending) + self.of(TenantState::Running);
        self.total() == 0
            || (open == 0 && self.of(TenantState::Failed) == 0 && self.of(TenantState::Done) > 0)
    }
}

/// The counts of the canary (batch 0) and of every other batch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    pub(crate) canary: Counts,
    pub(crate) rest: Counts,
}

/// Whether a tenant of `batch` may start now. This is what keeps every tenant after a failed canary
/// untouched: the store asks it in the transaction that starts a tenant.
pub(crate) fn may_start(batch: i64, tally: &Tally) -> bool {
    if batch == 0 {
        tally.canary.of(TenantState::Failed) == 0
    } else {
        tally.canary.proven()
    }
}

/// What the counts say about the rollout, or `None` while a tenant runs.
pub(crate) fn judge(tally: &Tally) -> Option<RolloutEvent> {
    let of = |state| (tally.canary.of(state), tally.rest.of(state));
    if of(TenantState::Running) != (0, 0) {
        return None;
    }
    let canary_open = tally.canary.of(TenantState::Pending) > 0;
    if !may_start(0, tally) || (!canary_open && !tally.canary.proven()) {
        return Some(RolloutEvent::CanaryFailed);
    }
    if of(TenantState::Pending) == (0, 0) {
        return Some(RolloutEvent::AllDone);
    }
    Some(RolloutEvent::Idle)
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
