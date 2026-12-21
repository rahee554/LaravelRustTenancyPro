//! The budget: bounded set of pools, accounting and LRU eviction.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::connection::{ConnectionEngine, ConnectionSink, connection_name_of};
use super::lease::PoolLease;
use super::limits::PoolLimits;
use crate::tenant::{Tenant, TenantDatabase, TenantId};

/// Why no lease was granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PoolError {
    /// The budget is full and every open pool has an active lease, so none can be evicted.
    Exhausted {
        /// Pools open (all leased).
        open_pools: u32,
    },
    /// The tenant's database settings changed while its open pool is in use. The old pool stays
    /// until its leases end; retry later.
    SettingsChanged,
    /// The tenant's open pool was registered for another database engine than the caller's (for
    /// example a SQLite HTTP layer and a MySQL job runtime sharing one budget), or for another
    /// SQLite directory ([`ConnectionSink::directory`]). Refused every time,
    /// idle or not: the two sides are configured differently and neither may use the other's
    /// connection. Fixed message, no tenant data.
    EngineMismatch,
}

impl fmt::Display for PoolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exhausted { open_pools } => write!(
                f,
                "tenant connection budget exhausted: all {open_pools} open pools are in use"
            ),
            Self::SettingsChanged => f.write_str(
                "this tenant's pool is in use and its database settings changed; \
                 retry after the running work finishes",
            ),
            Self::EngineMismatch => f.write_str(
                "this tenant's open connection was registered for another database engine",
            ),
        }
    }
}

impl std::error::Error for PoolError {}

/// A snapshot of the budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolStats {
    /// Registered tenant pools.
    pub open_pools: u32,
    /// Registered tenant pools with at least one active lease.
    pub leased_pools: u32,
    /// Active leases across all pools.
    pub leases: u64,
    /// Physical connections the open pools may open together (`open_pools * max_connections`).
    pub reserved_connections: u64,
}

pub(super) struct Slot {
    pub(super) name: String,
    /// The database settings the pool was registered with (password in a `Secret`, never
    /// printed). A tenant whose settings differ from these no longer matches this pool.
    pub(super) database: TenantDatabase,
    /// The engine the pool was registered for. Never reused by a caller of another engine.
    pub(super) engine: ConnectionEngine,
    /// The sink's tenant-file directory ([`ConnectionSink::directory`]), `None` for a server
    /// engine. Never reused by a caller of another directory. Never printed.
    pub(super) directory: Option<PathBuf>,
    pub(super) leases: u64,
    /// Value of `State::clock` at the last acquire or release; smaller is less recently used.
    pub(super) last_used: u64,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) pools: HashMap<TenantId, Slot>,
    pub(super) clock: u64,
}

impl State {
    pub(super) fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }
}

pub(super) fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    // `acquire` runs several steps (remove, unregister, register, insert). Each step leaves the
    // map consistent, so a poisoned lock is safe to keep using. A sink panic can leave an
    // uncounted framework entry, but it can never miscount a pool.
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Bounded set of tenant pools with leases and LRU eviction. Cheap to clone (shares the state).
/// Create one per application and share it with every tenant route.
#[derive(Clone)]
pub struct PoolBudget {
    limits: PoolLimits,
    state: Arc<Mutex<State>>,
}

impl fmt::Debug for PoolBudget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PoolBudget")
            .field("limits", &self.limits)
            .field("stats", &self.stats())
            .finish()
    }
}

impl PoolBudget {
    /// An empty budget.
    pub fn new(limits: PoolLimits) -> Self {
        Self {
            limits,
            state: Arc::default(),
        }
    }

    /// The limits this budget enforces.
    pub fn limits(&self) -> PoolLimits {
        self.limits
    }

    /// Leases `tenant`'s pool, registering it through `sink` first if it is not open. When the
    /// budget is full, evicts (unregisters) the least recently used pool that has no lease. Fails
    /// with [`PoolError::Exhausted`] when every open pool is leased; a leased pool is never evicted.
    ///
    /// An open pool is reused only while the tenant's database settings are the ones it was
    /// registered with. If they changed, an idle pool is unregistered and registered again with
    /// the new settings; a leased one is left alone and `SettingsChanged` is returned, so the caller
    /// retries once the running work has finished.
    ///
    /// An open pool registered for another engine than `sink.engine()`, or for another tenant-file
    /// directory than `sink.directory()`, is never reused or replaced:
    /// [`PoolError::EngineMismatch`].
    pub fn acquire(
        &self,
        tenant: &Tenant,
        sink: &dyn ConnectionSink,
    ) -> Result<PoolLease, PoolError> {
        let mut state = lock(&self.state);
        let now = state.tick();
        let engine = sink.engine();
        let directory = sink.directory();
        match state.pools.get(&tenant.id) {
            // Fail closed: a pool of another engine or directory is a wiring mismatch, not a
            // settings change.
            Some(slot) if slot.engine != engine || slot.directory.as_deref() != directory => {
                return Err(PoolError::EngineMismatch);
            }
            Some(slot) if slot.database != tenant.database => {
                // The tenant's credentials or host changed since the pool was registered.
                if slot.leases > 0 {
                    // Running work still uses the old settings: wait for it, do not mix.
                    return Err(PoolError::SettingsChanged);
                }
                // Remove first, then unregister: both happen under the lock, so no other call
                // sees the pool half removed, and the register below cannot be undone by this.
                if let Some(stale) = state.pools.remove(&tenant.id) {
                    sink.unregister(&stale.name);
                }
            }
            Some(_) => {
                if let Some(slot) = state.pools.get_mut(&tenant.id) {
                    slot.leases += 1;
                    slot.last_used = now;
                    return Ok(self.lease(&tenant.id, slot.name.clone()));
                }
            }
            None => {}
        }

        let capacity = self.limits.pool_capacity() as usize;
        while state.pools.len() >= capacity {
            let victim = state
                .pools
                .iter()
                .filter(|(_, slot)| slot.leases == 0)
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(id, _)| id.clone());
            let Some(victim) = victim else {
                return Err(PoolError::Exhausted {
                    open_pools: u32::try_from(state.pools.len()).unwrap_or(u32::MAX),
                });
            };
            // Remove from the map first, then unregister, all under the lock.
            if let Some(slot) = state.pools.remove(&victim) {
                sink.unregister(&slot.name);
            }
        }

        let name = connection_name_of(&tenant.id);
        sink.register(&name, tenant, self.limits.max_connections());
        state.pools.insert(
            tenant.id.clone(),
            Slot {
                name: name.clone(),
                database: tenant.database.clone(),
                engine,
                directory: directory.map(Path::to_path_buf),
                leases: 1,
                last_used: now,
            },
        );
        Ok(self.lease(&tenant.id, name))
    }

    fn lease(&self, tenant: &TenantId, connection: String) -> PoolLease {
        PoolLease::new(Arc::clone(&self.state), tenant.clone(), connection)
    }

    /// Unregisters `tenant`'s pool if it is open and has no lease (for example after its
    /// credentials changed). Returns whether it was removed; a leased pool is left alone.
    ///
    /// **Credential rotation.** [`acquire`](Self::acquire) already replaces an idle pool whose
    /// tenant settings changed, so `evict` is for dropping a pool without a new request (for
    /// example on tenant removal). A `false` return means the pool is leased (or not open): the
    /// caller must retry later, for example once the running requests have finished.
    pub fn evict(&self, tenant: &TenantId, sink: &dyn ConnectionSink) -> bool {
        let mut state = lock(&self.state);
        match state.pools.get(tenant) {
            Some(slot) if slot.leases == 0 => {
                if let Some(slot) = state.pools.remove(tenant) {
                    sink.unregister(&slot.name);
                }
                true
            }
            _ => false,
        }
    }

    /// Whether `tenant`'s pool is registered.
    pub fn is_open(&self, tenant: &TenantId) -> bool {
        lock(&self.state).pools.contains_key(tenant)
    }

    /// Active leases on `tenant`'s pool (0 when it is not open).
    pub fn leases(&self, tenant: &TenantId) -> u64 {
        lock(&self.state).pools.get(tenant).map_or(0, |s| s.leases)
    }

    /// Current counts.
    pub fn stats(&self) -> PoolStats {
        let state = lock(&self.state);
        let open_pools = u32::try_from(state.pools.len()).unwrap_or(u32::MAX);
        PoolStats {
            open_pools,
            leased_pools: u32::try_from(state.pools.values().filter(|s| s.leases > 0).count())
                .unwrap_or(u32::MAX),
            leases: state.pools.values().map(|s| s.leases).sum(),
            reserved_connections: u64::from(open_pools) * u64::from(self.limits.max_connections()),
        }
    }
}
