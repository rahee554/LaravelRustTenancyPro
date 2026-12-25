//! The budget: bounded set of pools, accounting and LRU eviction.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::connection::{ConnectionEngine, ConnectionSink, connection_name_of};
use super::lease::{Check, PoolLease};
use super::limits::PoolLimits;
use super::places::Places;
use super::read_time::ReadTime;
use crate::tenant::{Tenant, TenantDatabase, TenantId};

/// Why no lease was granted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PoolError {
    /// The budget is full and every open pool has an active lease, so none can be evicted.
    Exhausted {
        /// Pools open (all leased).
        open_pools: u32,
    },
    /// The tenant's engine, server or database changed, and this request cannot be served yet. Either
    /// its open pool is still in use on the old one and stays until its leases end, or the record
    /// passed here is the old one: it was not read after the newest record. Read it again and retry.
    SettingsChanged,
    /// The tenant's open pool was registered for another database engine than the caller's (for
    /// example a SQLite HTTP layer and a MySQL job runtime sharing one budget), or for another
    /// SQLite directory ([`ConnectionSink::directory`]), or the caller's engine is not the one
    /// stored with the tenant ([`TenantDatabase::engine`]). Refused every time,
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
                "this tenant's database settings changed: its pool is still in use on the old \
                 ones, or this request has an old record; retry later",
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
    /// When these settings were read, the latest of all requests that brought them.
    pub(super) read: ReadTime,
    /// The engine the pool was registered for. Never reused by a caller of another engine.
    pub(super) engine: ConnectionEngine,
    /// The sink's tenant-file directory ([`ConnectionSink::directory`]), `None` for a server
    /// engine. Never reused by a caller of another directory. Never printed.
    pub(super) directory: Option<PathBuf>,
    /// The sink's [`ConnectionSink::pin`] at the registration.
    pin: Option<String>,
    /// Runs once before the first use of this registration.
    check: Check,
    pub(super) leases: u64,
    /// Value of `State::clock` at the last acquire or release; smaller is less recently used.
    pub(super) last_used: u64,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) pools: HashMap<TenantId, Slot>,
    pub(super) clock: u64,
    /// The newest place read for each tenant, with a pool or without one.
    places: Places,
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

/// Whether two settings differ in the login (user and password) at most.
fn same_place(a: &TenantDatabase, b: &TenantDatabase) -> bool {
    a.engine == b.engine && a.host == b.host && a.name == b.name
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
    /// the new settings. A leased pool whose login alone changed (user or password, same server
    /// and database) is registered again over the same name, so a password rotation loses no
    /// request. Any other change under a lease returns `SettingsChanged`, so the caller retries
    /// once the running work has finished; the old settings get no new lease from then on.
    ///
    /// `tenant` counts as read just now, so pass a record you have just loaded. The request path
    /// knows when its cached records were read: an older login never replaces a newer one, and an
    /// older record of another engine, server or database is refused with `SettingsChanged`, whether
    /// a pool is open or not.
    ///
    /// An open pool registered for another engine than `sink.engine()`, or for another tenant-file
    /// directory than `sink.directory()`, is never reused:
    /// [`PoolError::EngineMismatch`]. It is replaced, like any other changed setting, only when the
    /// engine stored with the tenant ([`TenantDatabase::engine`]) changed since it was registered.
    ///
    /// A sink of another engine than the stored one is refused before anything else, so no caller
    /// can open a tenant on an engine its record does not name.
    pub fn acquire(
        &self,
        tenant: &Tenant,
        sink: &dyn ConnectionSink,
    ) -> Result<PoolLease, PoolError> {
        self.acquire_read(tenant, ReadTime::now(), sink)
    }

    /// [`acquire`](Self::acquire) for a record read at `read`. When only the login differs and the
    /// open pool's was read later, the open pool is leased as it is, idle or not.
    pub(crate) fn acquire_read(
        &self,
        tenant: &Tenant,
        read: ReadTime,
        sink: &dyn ConnectionSink,
    ) -> Result<PoolLease, PoolError> {
        let engine = sink.engine();
        let directory = sink.directory();
        let pin = sink.pin();
        let stored = tenant.database.engine;
        if stored.is_some_and(|stored| stored != engine) {
            return Err(PoolError::EngineMismatch);
        }
        let mut state = lock(&self.state);
        let now = state.tick();
        // Before any pool is touched, so a cached record from before a move closes and opens
        // nothing. A newer place is remembered here even when its pool cannot open yet.
        if !state.places.admit(tenant, read) {
            return Err(PoolError::SettingsChanged);
        }
        match state.pools.get(&tenant.id) {
            // Fail closed: a pool of another engine or directory is a wiring mismatch, not a
            // settings change, as long as the tenant's own record names the same engine as before.
            Some(slot)
                if slot.database.engine == stored
                    && (slot.engine != engine || slot.directory.as_deref() != directory) =>
            {
                return Err(PoolError::EngineMismatch);
            }
            Some(slot)
                if slot.database == tenant.database
                    || (same_place(&slot.database, &tenant.database)
                        && read.is_before(slot.read)) =>
            {
                let pinned = slot.pin.as_deref() == pin;
                // The pool must be opened again, and an older login may be gone already.
                if !pinned && slot.database != tenant.database {
                    return Err(PoolError::SettingsChanged);
                }
                if let Some(slot) = state.pools.get_mut(&tenant.id) {
                    if !pinned {
                        sink.register(&slot.name, tenant, self.limits.max_connections());
                        slot.pin = pin.map(str::to_owned);
                        slot.check = Check::default();
                    }
                    slot.read = slot.read.later(read);
                    slot.leases += 1;
                    slot.last_used = now;
                    return Ok(self.lease(&tenant.id, slot));
                }
            }
            Some(slot) if slot.leases > 0 && same_place(&slot.database, &tenant.database) => {
                // Only the login changed (`tenant:db-users`): register over the same name. New
                // queries use the new login; queries already running keep their connection. No
                // request has to wait.
                if let Some(slot) = state.pools.get_mut(&tenant.id) {
                    sink.register(&slot.name, tenant, self.limits.max_connections());
                    slot.database = tenant.database.clone();
                    slot.pin = pin.map(str::to_owned);
                    slot.check = Check::default();
                    slot.read = read;
                    slot.leases += 1;
                    slot.last_used = now;
                    return Ok(self.lease(&tenant.id, slot));
                }
            }
            Some(slot) => {
                if slot.leases > 0 {
                    // The tenant's engine, database or server changed since it was registered.
                    // Running work still uses the old settings: wait for it, do not mix.
                    return Err(PoolError::SettingsChanged);
                }
                // Remove first, then unregister: both happen under the lock, so no other call
                // sees the pool half removed, and the register below cannot be undone by this.
                if let Some(stale) = state.pools.remove(&tenant.id) {
                    sink.unregister(&stale.name);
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
        let slot = Slot {
            name,
            database: tenant.database.clone(),
            read,
            engine,
            directory: directory.map(Path::to_path_buf),
            pin: pin.map(str::to_owned),
            check: Check::default(),
            leases: 1,
            last_used: now,
        };
        let lease = self.lease(&tenant.id, &slot);
        state.pools.insert(tenant.id.clone(), slot);
        Ok(lease)
    }

    /// Asks and updates the memory of places without a pool, for a tenant in the shared database.
    /// That is a place too: a tenant can move between it and a database of its own.
    pub(crate) fn admit(&self, tenant: &Tenant, read: ReadTime) -> Result<(), PoolError> {
        if lock(&self.state).places.admit(tenant, read) {
            Ok(())
        } else {
            Err(PoolError::SettingsChanged)
        }
    }

    /// Whether [`acquire_read`](Self::acquire_read) refuses this record for its age, so reading it
    /// again helps and waiting does not.
    #[cfg(feature = "laravel")]
    pub(crate) fn is_outdated(&self, tenant: &Tenant, read: ReadTime) -> bool {
        lock(&self.state).places.is_outdated(tenant, read)
    }

    fn lease(&self, tenant: &TenantId, slot: &Slot) -> PoolLease {
        let (name, check) = (slot.name.clone(), slot.check.clone());
        PoolLease::new(Arc::clone(&self.state), tenant.clone(), name, check)
    }

    /// Unregisters `tenant`'s pool if it is open and has no lease (for example after its
    /// credentials changed). Returns whether it was removed; a leased pool is left alone. The budget
    /// still remembers the tenant's newest place, so an older record cannot open the old one.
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
