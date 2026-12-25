//! Rolling tenant migrations: a canary first, then batches, with pause, resume, cancel and retry.
//!
//! [`Rollouts`] keeps the whole plan and every tenant's outcome in two central tables, so any
//! process sees the same truth, and a rollout whose process was killed goes on where it stopped:
//!
//! - [`start`](Rollouts::start) saves the plan: the canary tenants (batch 0), then every other
//!   tenant in batches. It returns a [`RolloutWorker`], which does the work;
//! - if a canary fails, or none of them could be migrated, the rollout stops there. The check is
//!   made in the transaction that starts a tenant, so no other tenant is ever touched;
//! - a tenant that fails later is recorded, and the rollout goes on. [`retry`](Rollouts::retry)
//!   runs the failed and skipped tenants again;
//! - [`pause`](Rollouts::pause) and [`cancel`](Rollouts::cancel) work from any process. They take
//!   effect before the next tenant starts; a tenant that has started is always finished.
//!
//! **One worker, one rollout.** The database refuses a second unfinished rollout (a unique key),
//! and a rollout has one worker at a time: it holds a lease that it renews while it works. After
//! the lease ran out ([`lease`](Rollouts::lease)) [`resume`](Rollouts::resume) may take over. The
//! old worker, should it still be alive, can then start nothing more. A tenant's migrations also
//! run under the backend's own lock per tenant
//! ([`TenancyBackend::apply_migrations`](crate::TenancyBackend::apply_migrations)), which covers a
//! `tenant:migrate` beside the rollout. The lease compares the clocks of the servers, so keep them
//! in step.
//!
//! **Tenants that change meanwhile.** Each tenant's row is read again right before its turn. One
//! that is no longer active is skipped with its status, and a deleted one is reported as gone. A
//! tenant created after the start is added at the end, because the process that created it may
//! still run the old code. A tenant in maintenance is migrated: maintenance is when one migrates.
//!
//! Each tenant is migrated exactly as `tenant:migrate` does it, through the application's
//! [`TenancyBackend`](crate::TenancyBackend), so a rollout works on every engine that backend
//! supports. It does not run on [`RunEach`](crate::run_each::RunEach), which has no PostgreSQL
//! engine and leases a request pool for each tenant. The central tables work on MySQL, MariaDB,
//! PostgreSQL and SQLite.

use std::fmt;

use laravel::db::{self, Connection};

use crate::run_each::inside_tenant;
use crate::tenant::TenantId;

mod claim;
mod control;
mod error;
#[cfg(all(test, feature = "sqlite"))]
pub(crate) mod fixtures;
mod state;
mod status;
mod store;
mod work;

pub use control::Resumed;
pub use error::RolloutError;
pub use state::{RolloutState, TenantState};
pub use status::{RolloutStatus, RolloutTenant};
pub use store::{ROLLOUT_TENANTS_TABLE, ROLLOUTS_TABLE};

/// How many tenants a batch has, unless the plan says otherwise.
pub const DEFAULT_BATCH_SIZE: u32 = 10;
/// The most tenants a batch may have: each one being migrated holds several connections.
pub const MAX_BATCH_SIZE: u32 = 100;
/// How long a worker may be silent before another process may take over, in seconds.
pub const DEFAULT_LEASE_SECONDS: u32 = 60;

/// The tenants that go first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Canary {
    /// The first so many active tenants, by id. 0 means no canary.
    First(u32),
    /// These tenants. Each must exist and be active.
    Tenants(Vec<TenantId>),
}

/// What a rollout does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RolloutPlan {
    /// The tenants that go first.
    pub canary: Canary,
    /// How many tenants a batch has: 1 to [`MAX_BATCH_SIZE`], and a number outside is moved to
    /// the nearest. They are migrated at the same time.
    pub batch_size: u32,
    /// Seconds to wait after a batch, the canary's included, before the next one.
    pub batch_pause: u32,
}

impl Default for RolloutPlan {
    /// One canary tenant, then batches of [`DEFAULT_BATCH_SIZE`] without a wait.
    fn default() -> Self {
        Self {
            canary: Canary::First(1),
            batch_size: DEFAULT_BATCH_SIZE,
            batch_pause: 0,
        }
    }
}

impl RolloutPlan {
    fn size(&self) -> i64 {
        i64::from(self.batch_size.clamp(1, MAX_BATCH_SIZE))
    }
}

/// The rollouts of one central database. Every method acts on the latest rollout, must run inside
/// the application, and is refused inside a tenant's request, job or task.
#[derive(Debug, Clone)]
pub struct Rollouts {
    connection: String,
    lease: u32,
}

impl Rollouts {
    /// Uses the framework connection `connection`, which must reach the central database.
    pub fn new(connection: impl Into<String>) -> Self {
        Self {
            connection: connection.into(),
            lease: DEFAULT_LEASE_SECONDS,
        }
    }

    /// How long a worker may be silent before another process may take over (at least 4 seconds).
    /// It reports four times in that time.
    #[must_use]
    pub fn lease(mut self, seconds: u32) -> Self {
        self.lease = seconds.max(4);
        self
    }

    fn connection(&self) -> Result<Connection, RolloutError> {
        if inside_tenant() {
            return Err(RolloutError::InsideTenant);
        }
        db::connection(&self.connection).map_err(RolloutError::store)
    }

    /// The end of a lease taken or renewed now.
    fn lease_end(&self) -> i64 {
        store::now().saturating_add(i64::from(self.lease))
    }
}

/// The right to work on a rollout. [`run`](Self::run) does the work. One that is dropped without
/// it leaves the rollout to the next [`resume`](Rollouts::resume), once the lease ran out.
pub struct RolloutWorker {
    rollouts: Rollouts,
    id: i64,
    token: String,
}

impl RolloutWorker {
    /// The rollout's number.
    pub fn rollout(&self) -> i64 {
        self.id
    }
}

impl fmt::Debug for RolloutWorker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RolloutWorker")
            .field("rollout", &self.id)
            .finish_non_exhaustive()
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
