//! The request path's view of the maintenance table: one snapshot, cached for a time to live.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use moka::future::Cache;

use super::{MaintenanceSnapshot, MaintenanceState, MaintenanceStore};
use crate::backend::BackendError;
use crate::tenant::TenantId;

/// How long a loaded snapshot is used before the table is read again.
pub const DEFAULT_MAINTENANCE_TTL: Duration = Duration::from_secs(30);

/// Why the init future did not produce a cacheable snapshot. moka caches only `Ok` values.
enum Miss {
    /// The store failed. Not cached.
    Failed(BackendError),
    /// [`MaintenanceCache::invalidate`] ran during the load, so its result is not cached.
    Stale {
        snapshot: Arc<MaintenanceSnapshot>,
        loaded_at: u64,
    },
}

/// The maintenance table, cached in this process. Cheap to clone (clones share the cache).
///
/// Concurrent misses share one load. A failed load is not cached. A load that overlaps
/// [`invalidate`](Self::invalidate) is not cached either, and a read that started after the
/// invalidation loads again, so `invalidate` is never undone by a load already running (the
/// [`TenantRegistry`](crate::registry::TenantRegistry) uses the same epoch rule).
#[derive(Clone)]
pub struct MaintenanceCache {
    store: Arc<dyn MaintenanceStore>,
    cache: Cache<(), Arc<MaintenanceSnapshot>>,
    epoch: Arc<AtomicU64>,
}

impl fmt::Debug for MaintenanceCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MaintenanceCache").finish_non_exhaustive()
    }
}

impl MaintenanceCache {
    /// Reads `store`, keeping each snapshot for `ttl`.
    pub fn new(store: Arc<dyn MaintenanceStore>, ttl: Duration) -> Self {
        Self {
            store,
            cache: Cache::builder().max_capacity(1).time_to_live(ttl).build(),
            epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Reads `store` with [`DEFAULT_MAINTENANCE_TTL`].
    pub fn with_default_ttl(store: Arc<dyn MaintenanceStore>) -> Self {
        Self::new(store, DEFAULT_MAINTENANCE_TTL)
    }

    /// How long a snapshot is used.
    #[cfg(feature = "laravel")]
    pub(crate) fn lifetime(&self) -> Duration {
        self.cache.policy().time_to_live().unwrap_or(Duration::MAX)
    }

    /// The store behind the cache, for writes.
    pub fn store(&self) -> &Arc<dyn MaintenanceStore> {
        &self.store
    }

    /// The current snapshot, from the cache or freshly loaded.
    ///
    /// # Errors
    ///
    /// The store's error when a load was needed and failed. It is not cached.
    pub async fn snapshot(&self) -> Result<Arc<MaintenanceSnapshot>, BackendError> {
        let start = self.epoch.load(Ordering::SeqCst);
        match self.cache.try_get_with((), self.load()).await {
            Ok(snapshot) => {
                if self.epoch.load(Ordering::SeqCst) != start {
                    self.cache.invalidate(&()).await;
                }
                Ok(snapshot)
            }
            Err(miss) => match &*miss {
                Miss::Failed(err) => Err(err.clone()),
                // This read started after an invalidation the shared load missed: read again,
                // without caching (a later read caches).
                Miss::Stale { loaded_at, .. } if start > *loaded_at => {
                    self.store.load().await.map(Arc::new)
                }
                Miss::Stale { snapshot, .. } => Ok(Arc::clone(snapshot)),
            },
        }
    }

    async fn load(&self) -> Result<Arc<MaintenanceSnapshot>, Miss> {
        let loaded_at = self.epoch.load(Ordering::SeqCst);
        let snapshot = Arc::new(self.store.load().await.map_err(Miss::Failed)?);
        if self.epoch.load(Ordering::SeqCst) == loaded_at {
            Ok(snapshot)
        } else {
            Err(Miss::Stale {
                snapshot,
                loaded_at,
            })
        }
    }

    /// The entry that puts tenant `id` in maintenance (its own, else the all-tenants one).
    ///
    /// # Errors
    ///
    /// See [`snapshot`](Self::snapshot).
    pub async fn tenant(&self, id: &TenantId) -> Result<Option<MaintenanceState>, BackendError> {
        Ok(self.snapshot().await?.for_tenant(id).cloned())
    }

    /// The central entry, if the central application is in maintenance.
    ///
    /// # Errors
    ///
    /// See [`snapshot`](Self::snapshot).
    pub async fn central(&self) -> Result<Option<MaintenanceState>, BackendError> {
        Ok(self.snapshot().await?.central().cloned())
    }

    /// Whether the central application is in maintenance. Fails closed: when the table cannot be
    /// read the answer is `true`. Use [`central`](Self::central) to tell the two apart.
    pub async fn is_central_in_maintenance(&self) -> bool {
        !matches!(self.central().await, Ok(None))
    }

    /// Drops the cached snapshot in this process, so the next read loads the table. Call it after
    /// a maintenance change made in this process. Other processes see the change when their own
    /// snapshot expires.
    pub fn invalidate(&self) {
        // Epoch first: `snapshot` relies on it (see the type's documentation).
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.cache.invalidate_all();
    }
}
