//! Leases that keep a pool from being evicted.

use std::fmt;
use std::sync::{Arc, Mutex};

use super::budget::{State, lock};
use crate::tenant::TenantId;

/// Keeps one tenant pool from being evicted. Hold it for as long as work runs on the pool's
/// connection; dropping it (also when the request future is cancelled) releases the lease.
pub struct PoolLease {
    state: Arc<Mutex<State>>,
    tenant: TenantId,
    connection: String,
    #[cfg_attr(not(feature = "laravel"), allow(dead_code))]
    check: Check,
}

/// The check of one registration (`check.rs`); nothing to check without the framework.
#[cfg(feature = "laravel")]
pub(super) type Check = Arc<super::PoolCheck>;
/// The check of one registration; nothing to check without the framework.
#[cfg(not(feature = "laravel"))]
#[derive(Clone, Default)]
pub(super) struct Check(());

impl PoolLease {
    pub(super) fn new(
        state: Arc<Mutex<State>>,
        tenant: TenantId,
        connection: String,
        check: Check,
    ) -> Self {
        Self {
            state,
            tenant,
            connection,
            check,
        }
    }

    /// The check of the registration this lease was given on.
    #[cfg(feature = "laravel")]
    pub(crate) fn check(&self) -> &super::PoolCheck {
        &self.check
    }

    /// The connection name to run the tenant's queries on.
    pub fn connection_name(&self) -> &str {
        &self.connection
    }

    /// The tenant this lease is for.
    pub fn tenant(&self) -> &TenantId {
        &self.tenant
    }
}

impl fmt::Debug for PoolLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PoolLease")
            .field("tenant", &self.tenant)
            .field("connection", &self.connection)
            .finish()
    }
}

impl Drop for PoolLease {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        let now = state.tick();
        // The slot is always there: a slot with a lease is never removed.
        if let Some(slot) = state.pools.get_mut(&self.tenant) {
            slot.leases = slot.leases.saturating_sub(1);
            slot.last_used = now;
        }
    }
}
