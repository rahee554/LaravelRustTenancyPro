//! Where maintenance entries are kept: the [`MaintenanceStore`] port, and an in-process store.

use std::sync::Mutex;

use super::{MaintenanceScope, MaintenanceSnapshot, MaintenanceState};
use crate::backend::{BackendError, BackendResult, BoxFuture};

/// Reads and writes maintenance entries. The central-database implementation is
/// `SqlMaintenanceStore` (feature `laravel`); [`MemoryMaintenanceStore`] keeps them in memory.
///
/// Implementations must never put a credential or connection string into a [`BackendError`].
pub trait MaintenanceStore: Send + Sync {
    /// Every entry. Read on the writer, so a change is seen as soon as it is made.
    fn load(&self) -> BoxFuture<'_, BackendResult<MaintenanceSnapshot>>;

    /// Sets the entry of `scope`, replacing one that is there.
    fn put<'a>(
        &'a self,
        scope: &'a MaintenanceScope,
        state: &'a MaintenanceState,
    ) -> BoxFuture<'a, BackendResult<()>>;

    /// Removes the entry of `scope`. `true` when there was one.
    fn remove<'a>(&'a self, scope: &'a MaintenanceScope) -> BoxFuture<'a, BackendResult<bool>>;

    /// Whether [`load`](Self::load) also says which tenants moved to another database lately, so
    /// that a server drops the records it had cached. No tenant is moved without it.
    fn knows_moves(&self) -> bool {
        false
    }
}

#[derive(Default)]
struct Inner {
    snapshot: MaintenanceSnapshot,
    loads: usize,
    writes: usize,
    failing: bool,
}

/// A [`MaintenanceStore`] in this process's memory, for tests and single-process applications.
/// It also counts loads and writes, and can be told to fail like a central database that is down.
#[derive(Default)]
pub struct MemoryMaintenanceStore {
    inner: Mutex<Inner>,
}

impl MemoryMaintenanceStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// How many times [`load`](MaintenanceStore::load) ran.
    pub fn loads(&self) -> usize {
        self.lock().loads
    }

    /// How many successful [`put`](MaintenanceStore::put) and
    /// [`remove`](MaintenanceStore::remove) calls changed something.
    pub fn writes(&self) -> usize {
        self.lock().writes
    }

    /// Makes every call fail (`true`) or work again (`false`).
    pub fn set_failing(&self, failing: bool) {
        self.lock().failing = failing;
    }

    fn check(inner: &Inner) -> BackendResult<()> {
        if inner.failing {
            Err(BackendError::new("the maintenance store is unavailable"))
        } else {
            Ok(())
        }
    }
}

impl MaintenanceStore for MemoryMaintenanceStore {
    fn load(&self) -> BoxFuture<'_, BackendResult<MaintenanceSnapshot>> {
        Box::pin(async move {
            let mut inner = self.lock();
            inner.loads += 1;
            Self::check(&inner)?;
            Ok(inner.snapshot.clone())
        })
    }

    fn put<'a>(
        &'a self,
        scope: &'a MaintenanceScope,
        state: &'a MaintenanceState,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let mut inner = self.lock();
            Self::check(&inner)?;
            inner.snapshot.insert(scope.clone(), state.clone());
            inner.writes += 1;
            Ok(())
        })
    }

    fn remove<'a>(&'a self, scope: &'a MaintenanceScope) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async move {
            let mut inner = self.lock();
            Self::check(&inner)?;
            let removed = inner.snapshot.remove(scope);
            if removed {
                inner.writes += 1;
            }
            Ok(removed)
        })
    }
}
