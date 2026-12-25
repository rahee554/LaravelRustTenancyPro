//! Each tenant's stored domains, cached for the redirect and the URL helpers.

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use moka::future::Cache;

use crate::backend::BackendError;
use crate::ops::admin::DomainSet;
use crate::tenant::TenantId;

const MAX_ENTRIES: u64 = 10_000;

/// A bounded cache, cheap to clone (the clones share it). One process only, like
/// [`TenantRegistry`](crate::registry::TenantRegistry): another process sees a domain change when
/// its entry expires.
#[derive(Clone)]
pub struct DomainCache {
    entries: Cache<TenantId, Arc<DomainSet>>,
    /// Bumped by every `forget`, so a load that overlaps one is not kept.
    epoch: Arc<AtomicU64>,
}

impl fmt::Debug for DomainCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DomainCache")
            .field("entries", &self.entries.entry_count())
            .finish()
    }
}

impl Default for DomainCache {
    /// Entries live for 60 seconds.
    fn default() -> Self {
        Self::new(Duration::from_secs(60))
    }
}

impl DomainCache {
    /// Entries live for `ttl`.
    pub fn new(ttl: Duration) -> Self {
        Self {
            entries: Cache::builder()
                .max_capacity(MAX_ENTRIES)
                .time_to_live(ttl)
                .build(),
            epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    /// The cached domains of `tenant`, or what `load` returns. Errors and unknown tenants are not
    /// cached.
    ///
    /// # Errors
    ///
    /// What `load` returns.
    pub async fn get_or_load<F, Fut>(
        &self,
        tenant: &TenantId,
        load: F,
    ) -> Result<Option<Arc<DomainSet>>, BackendError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Option<DomainSet>, BackendError>>,
    {
        if let Some(found) = self.entries.get(tenant).await {
            return Ok(Some(found));
        }
        let before = self.epoch.load(Ordering::SeqCst);
        let Some(set) = load().await? else {
            return Ok(None);
        };
        let set = Arc::new(set);
        self.entries.insert(tenant.clone(), Arc::clone(&set)).await;
        if self.epoch.load(Ordering::SeqCst) != before {
            self.entries.invalidate(tenant).await;
        }
        Ok(Some(set))
    }

    /// Drops the entry of `tenant`.
    pub async fn forget(&self, tenant: &TenantId) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.entries.invalidate(tenant).await;
    }
}
