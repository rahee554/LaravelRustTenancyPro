//! Tenant registry: a bounded, TTL-based cache in front of the central tenant lookup.
//!
//! The registry does not talk to a database. The caller passes a loader (an async closure) to
//! [`TenantRegistry::lookup`]; the registry calls it only on a cache miss.
//!
//! - **Positive cache:** host to [`Tenant`], with a maximum entry count and a time to live.
//! - **Negative cache:** hosts the loader reported as unknown, with its own (usually shorter) time to
//!   live and its own maximum entry count, so a flood of random hosts cannot evict real tenants.
//! - **Single flight:** concurrent misses for one host share one loader call
//!   (`moka::future::Cache::try_get_with`).
//! - **Invalidation:** [`TenantRegistry::invalidate_tenant`] drops every cached host of a tenant,
//!   [`TenantRegistry::forget_host`] drops one host from both caches. A load that was already
//!   running when either is called is not cached (see [`TenantRegistry::lookup`]).
//! - **Status:** a tenant that is not [`TenantStatus::is_servable`](crate::tenant::TenantStatus::is_servable) is refused on every lookup,
//!   including cache hits.
//!
//! **One process only.** Both caches live in this process. `invalidate_tenant` and `forget_host`
//! are not propagated to other instances (other processes or servers using the same central
//! database); each instance keeps its own entries until they expire. The positive time to live
//! ([`RegistryConfig::ttl`]) therefore bounds how long another instance can keep serving a tenant
//! that was suspended, and [`RegistryConfig::negative_ttl`] bounds how long it can keep refusing a
//! newly added host.
//!
//! Hosts are normalized with [`Domain::parse`] before they are used as keys. The PHP reference
//! (`DomainResolver.php`) caches `domain -> tenant` for `artflow-tenancy.cache.resolver_ttl`
//! (default 3600 s) and offers `invalidate($domain)` and `invalidateForTenant($tenant)`; this module
//! keeps that shape but adds a bound and a negative cache.
//!
//! Nothing here logs or prints a tenant; `Tenant`'s `Debug` already redacts the password.

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use moka::future::Cache;

use crate::domain::Domain;
use crate::middleware::TenantContext;
use crate::pool::ReadTime;
use crate::tenant::{Tenant, TenantId};

mod types;

pub use types::{LoaderError, RegistryConfig, RegistryError};

/// Internal init-future error. moka caches only `Ok` values, so none of these is cached.
enum Miss<E> {
    /// Unknown host (now in the negative cache).
    NotFound,
    /// The loader failed.
    Loader(Arc<E>),
    /// The load ran while the invalidation epoch changed. `tenant` is what it loaded (`None`:
    /// unknown host), `loaded_at` the epoch read just before the loader was called.
    Stale {
        tenant: Option<TenantContext>,
        loaded_at: u64,
    },
}

/// Cached host to tenant lookup. Cheap to clone (shares the caches).
#[derive(Clone)]
pub struct TenantRegistry {
    /// Each tenant with the time it was read, which the pool budget needs.
    positive: Cache<Domain, TenantContext>,
    negative: Cache<Domain, ()>,
    /// Invalidation epoch: bumped by every `invalidate_tenant` and `forget_host`, before they
    /// touch the caches. See `lookup`.
    epoch: Arc<AtomicU64>,
}

impl fmt::Debug for TenantRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantRegistry")
            .field("entries", &self.positive.entry_count())
            .field("negative_entries", &self.negative.entry_count())
            .finish()
    }
}

impl Default for TenantRegistry {
    fn default() -> Self {
        Self::new(RegistryConfig::default())
    }
}

/// The status check applied to every tenant a lookup returns, cached or not.
fn servable<E>(context: TenantContext) -> Result<TenantContext, RegistryError<E>> {
    let status = context.tenant().status;
    if status.is_servable() {
        Ok(context)
    } else {
        Err(RegistryError::NotServable(status))
    }
}

impl TenantRegistry {
    /// Builds an empty registry.
    pub fn new(config: RegistryConfig) -> Self {
        Self {
            positive: Cache::builder()
                .max_capacity(config.max_entries)
                .time_to_live(config.ttl)
                .support_invalidation_closures()
                .build(),
            negative: Cache::builder()
                .max_capacity(config.negative_max_entries)
                .time_to_live(config.negative_ttl)
                .build(),
            epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Finds the servable tenant for `host`.
    ///
    /// `host` may carry a port or uppercase letters; it is normalized first. On a miss the
    /// `loader` is called once with the normalized host, even when many tasks miss at the same
    /// time. It returns `Ok(Some(tenant))`, `Ok(None)` for an unknown host (cached as negative),
    /// or `Err` (not cached).
    ///
    /// A load that overlaps [`invalidate_tenant`](Self::invalidate_tenant) or
    /// [`forget_host`](Self::forget_host) is not cached. A lookup that started before the
    /// invalidation may return that load's result once; a lookup that started after it loads
    /// again with its own `loader` (so the loader can be called twice for one lookup).
    pub async fn lookup<F, Fut, E>(
        &self,
        host: &str,
        loader: F,
    ) -> Result<Arc<Tenant>, RegistryError<E>>
    where
        F: FnOnce(Domain) -> Fut,
        Fut: Future<Output = Result<Option<Tenant>, E>>,
        E: Send + Sync + 'static,
    {
        let context = self.lookup_context(host, loader).await?;
        Ok(context.into_tenant())
    }

    /// [`lookup`](Self::lookup), with the time the record was read.
    pub(crate) async fn lookup_context<F, Fut, E>(
        &self,
        host: &str,
        loader: F,
    ) -> Result<TenantContext, RegistryError<E>>
    where
        F: FnOnce(Domain) -> Fut,
        Fut: Future<Output = Result<Option<Tenant>, E>>,
        E: Send + Sync + 'static,
    {
        // Invalidation epoch (moka-0.12.16, `src/future/cache.rs`):
        // `invalidate_entries_if` hides only entries inserted before or at the time it was
        // called (cache.rs:1391-1396, fn at :1424) and `invalidate` (:1350) removes only what is
        // there now. Without more, a load running when `invalidate_tenant`/`forget_host` is
        // called inserts its older result afterwards and serves it for the full TTL, to its
        // waiters too. `try_get_with` (:1305) inserts only `Ok` values and hands the leader's
        // result, `Ok` or `Err`, to every waiter (`src/future/value_initializer.rs:239-253`).
        //
        // 1. `load` reads the epoch before and after the loader. If it changed, the result comes
        //    back as `Miss::Stale`, an error, so it is not cached. A task that started no later
        //    than the load (`start <= loaded_at`) overlapped the invalidation and may use it. A
        //    task that started after an invalidation the load missed reloads once; its own
        //    loader is unused, because it only waited.
        // 2. If the epoch changes between `load`'s last check and moka's insert, the insert can
        //    land after the predicate. Every task whose call overlapped an epoch change evicts
        //    the host afterwards. Invalidations bump the epoch before touching the caches, so an
        //    insert that no task sees as overlapping came before the predicate and is hidden.
        //
        // Chosen over reloading on every overlap: never caches a result older than an
        // invalidation and costs at most one extra load per overlapping lookup. Residual: a
        // task that starts after an invalidation and joins a load in the few instructions
        // between `load`'s last check and moka publishing the value gets that value once (still
        // status-checked); the leader evicts it unless the leader is cancelled at that moment.
        let domain = Domain::parse(host).map_err(RegistryError::InvalidHost)?;
        let mut loader = Some(loader);
        let mut retried = false;
        loop {
            let start = self.epoch.load(Ordering::SeqCst);
            let result = self
                .positive
                .try_get_with(domain.clone(), self.load(&domain, &mut loader))
                .await;
            let miss = match result {
                Ok(tenant) => {
                    if self.epoch.load(Ordering::SeqCst) != start {
                        self.positive.invalidate(&domain).await;
                    }
                    return servable(tenant);
                }
                Err(miss) => miss,
            };
            match &*miss {
                Miss::NotFound => return Err(RegistryError::NotFound),
                Miss::Loader(e) => return Err(RegistryError::Loader(LoaderError(Arc::clone(e)))),
                Miss::Stale { loaded_at, .. } if start > *loaded_at && !retried => {
                    retried = true;
                }
                Miss::Stale { tenant, .. } => {
                    return match tenant {
                        Some(tenant) => servable(tenant.clone()),
                        None => Err(RegistryError::NotFound),
                    };
                }
            }
        }
    }

    /// The init future for one `try_get_with` attempt. Takes the loader out of `slot` only when
    /// it runs, so a task that merely waited keeps its loader for a retry.
    async fn load<F, Fut, E>(
        &self,
        domain: &Domain,
        slot: &mut Option<F>,
    ) -> Result<TenantContext, Miss<E>>
    where
        F: FnOnce(Domain) -> Fut,
        Fut: Future<Output = Result<Option<Tenant>, E>>,
    {
        // Concurrent waiters already share the leader's result through `try_get_with`. This
        // check is for later, sequential lookups: a negative entry lives in the other cache, so
        // they still miss the positive cache and would otherwise call the loader again.
        if self.negative.contains_key(domain) {
            return Err(Miss::NotFound);
        }
        // Each attempt's init runs at most once, and `lookup` retries only after an attempt in
        // which its init did not run, so the loader is always here. Fail closed if it is not.
        let Some(loader) = slot.take() else {
            return Err(Miss::NotFound);
        };
        let loaded_at = self.epoch.load(Ordering::SeqCst);
        let (loaded, read) = ReadTime::of(|| loader(domain.clone())).await;
        match loaded {
            Ok(Some(tenant)) => {
                let tenant = TenantContext::new(Arc::new(tenant)).read_at(read);
                if self.epoch.load(Ordering::SeqCst) == loaded_at {
                    Ok(tenant)
                } else {
                    Err(Miss::Stale {
                        tenant: Some(tenant),
                        loaded_at,
                    })
                }
            }
            Ok(None) => {
                // Insert, then check: a `forget_host` that bumps the epoch after this check
                // removes the entry after it was inserted.
                self.negative.insert(domain.clone(), ()).await;
                if self.epoch.load(Ordering::SeqCst) == loaded_at {
                    Err(Miss::NotFound)
                } else {
                    self.negative.invalidate(domain).await;
                    Err(Miss::Stale {
                        tenant: None,
                        loaded_at,
                    })
                }
            }
            Err(e) => Err(Miss::Loader(Arc::new(e))),
        }
    }

    /// Drops every cached host of `tenant`, so the next lookup of each reloads it (and sees a
    /// changed status). Entries are dropped lazily, but lookups never return them afterwards.
    ///
    /// A load that is running when this is called is not cached (see [`lookup`](Self::lookup)).
    /// This affects this process only; other instances keep their entries until the TTL ends.
    pub fn invalidate_tenant(&self, tenant: &TenantId) {
        // Epoch first: `lookup` relies on it (see the comment there).
        self.epoch.fetch_add(1, Ordering::SeqCst);
        let id = tenant.clone();
        // Cannot fail: the cache is built with `support_invalidation_closures`.
        let _ = self
            .positive
            .invalidate_entries_if(move |_, t| t.tenant().id == id);
    }

    /// Drops `context`'s record and every one of its tenant that began to be read no later. A record
    /// read since then stays, and so does one that is being loaded now: if it is old as well, its own
    /// refusal drops it.
    #[cfg(feature = "laravel")]
    pub(crate) fn forget_read(&self, context: &TenantContext) {
        let (id, read) = (context.tenant().id.clone(), context.read());
        // Cannot fail: the cache is built with `support_invalidation_closures`.
        let _ = self
            .positive
            .invalidate_entries_if(move |_, t| t.tenant().id == id && read.later(t.read()) == read);
    }

    /// Drops one host from the positive and the negative cache. Use it when a host is added.
    /// An unparsable host is ignored (it can never be cached). Like
    /// [`invalidate_tenant`](Self::invalidate_tenant), it covers loads already running and
    /// affects this process only.
    pub async fn forget_host(&self, host: &str) {
        if let Ok(domain) = Domain::parse(host) {
            // Epoch first: `lookup` relies on it (see the comment there).
            self.epoch.fetch_add(1, Ordering::SeqCst);
            self.positive.invalidate(&domain).await;
            self.negative.invalidate(&domain).await;
        }
    }

    /// Number of cached tenants (approximate until [`run_pending_tasks`](Self::run_pending_tasks)).
    pub fn entry_count(&self) -> u64 {
        self.positive.entry_count()
    }

    /// Number of cached unknown hosts (approximate until `run_pending_tasks`).
    pub fn negative_entry_count(&self) -> u64 {
        self.negative.entry_count()
    }

    /// Runs the cache's pending eviction and invalidation work now.
    pub async fn run_pending_tasks(&self) {
        self.positive.run_pending_tasks().await;
        self.negative.run_pending_tasks().await;
    }
}

#[cfg(feature = "laravel")]
mod follow;
#[cfg(test)]
mod tests;
