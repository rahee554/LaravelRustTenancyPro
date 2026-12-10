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
//! - **Status:** a tenant that is not [`TenantStatus::is_servable`] is refused on every lookup,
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
use std::time::Duration;

use moka::future::Cache;

use crate::domain::{Domain, DomainError};
use crate::tenant::{Tenant, TenantId, TenantStatus};

/// Cache sizes and lifetimes for a [`TenantRegistry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryConfig {
    /// Maximum number of cached tenants (hosts).
    pub max_entries: u64,
    /// How long a found tenant stays cached.
    pub ttl: Duration,
    /// Maximum number of cached unknown hosts.
    pub negative_max_entries: u64,
    /// How long an unknown host stays cached.
    pub negative_ttl: Duration,
}

impl Default for RegistryConfig {
    /// 10 000 tenants for one hour (the PHP `resolver_ttl` default), 10 000 unknown hosts for
    /// 30 seconds.
    fn default() -> Self {
        Self {
            max_entries: 10_000,
            ttl: Duration::from_secs(3600),
            negative_max_entries: 10_000,
            negative_ttl: Duration::from_secs(30),
        }
    }
}

/// Why a lookup did not return a tenant. `E` is the loader's own error type.
#[derive(Debug)]
pub enum RegistryError<E> {
    /// The host is not a valid hostname.
    InvalidHost(DomainError),
    /// No tenant owns this host.
    NotFound,
    /// The tenant exists but its status does not allow serving requests.
    NotServable(TenantStatus),
    /// The loader failed. A failure is never cached: single flight shares it only with the tasks
    /// already waiting on that same load, and the next lookup calls the loader again.
    Loader(LoaderError<E>),
}

impl<E> fmt::Display for RegistryError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHost(e) => write!(f, "invalid host: {e}"),
            Self::NotFound => f.write_str("no tenant for this host"),
            Self::NotServable(status) => write!(f, "tenant is not servable (status {status:?})"),
            Self::Loader(_) => f.write_str("tenant lookup failed"),
        }
    }
}

impl<E: fmt::Debug> std::error::Error for RegistryError<E> {}

/// Internal init-future error. moka caches only `Ok` values, so none of these is cached.
enum Miss<E> {
    /// Unknown host (now in the negative cache).
    NotFound,
    /// The loader failed.
    Loader(Arc<E>),
    /// The load ran while the invalidation epoch changed. `tenant` is what it loaded (`None`:
    /// unknown host), `loaded_at` the epoch read just before the loader was called.
    Stale {
        tenant: Option<Arc<Tenant>>,
        loaded_at: u64,
    },
}

/// A loader failure, shared among all tasks that waited for the same load.
pub struct LoaderError<E>(Arc<E>);

impl<E> LoaderError<E> {
    /// The error the loader returned.
    pub fn inner(&self) -> &E {
        &self.0
    }
}

impl<E: fmt::Debug> fmt::Debug for LoaderError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("LoaderError").field(self.inner()).finish()
    }
}

/// Cached host to tenant lookup. Cheap to clone (shares the caches).
#[derive(Clone)]
pub struct TenantRegistry {
    positive: Cache<Domain, Arc<Tenant>>,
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
fn servable<E>(tenant: Arc<Tenant>) -> Result<Arc<Tenant>, RegistryError<E>> {
    if tenant.status.is_servable() {
        Ok(tenant)
    } else {
        Err(RegistryError::NotServable(tenant.status))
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
                        Some(tenant) => servable(Arc::clone(tenant)),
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
    ) -> Result<Arc<Tenant>, Miss<E>>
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
        match loader(domain.clone()).await {
            Ok(Some(tenant)) => {
                let tenant = Arc::new(tenant);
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
        let _ = self.positive.invalidate_entries_if(move |_, t| t.id == id);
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

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Barrier, Mutex};
    use std::task::{Context, Poll, Wake, Waker};
    use std::thread;

    use super::*;
    use crate::secret::Secret;
    use crate::tenant::{DatabaseName, TenantDatabase};

    struct ThreadWaker(thread::Thread);

    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    /// Minimal executor: the crate has no async runtime dependency.
    fn block_on<T>(fut: impl Future<Output = T>) -> T {
        let mut fut = pin!(fut);
        let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
        let mut cx = Context::from_waker(&waker);
        loop {
            if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
                return v;
            }
            thread::park();
        }
    }

    fn tenant(id: &str, status: TenantStatus) -> Tenant {
        Tenant {
            id: TenantId::new(id).unwrap(),
            status,
            database: TenantDatabase {
                host: "127.0.0.1".into(),
                name: DatabaseName::new("tenant_db").unwrap(),
                username: "app".into(),
                password: Secret::new("pw"),
            },
        }
    }

    /// A fake central database: host to (tenant id, status), plus a call counter.
    #[derive(Clone, Default)]
    struct FakeDb {
        rows: Arc<Mutex<Vec<(String, String, TenantStatus)>>>,
        calls: Arc<AtomicUsize>,
        fast: bool,
    }

    impl FakeDb {
        fn with(rows: &[(&str, &str)]) -> Self {
            let db = Self::default();
            for (host, id) in rows {
                db.rows.lock().unwrap().push((
                    host.to_string(),
                    id.to_string(),
                    TenantStatus::Active,
                ));
            }
            db
        }

        fn set_status(&self, id: &str, status: TenantStatus) {
            for row in self.rows.lock().unwrap().iter_mut() {
                if row.1 == id {
                    row.2 = status;
                }
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        async fn load(&self, host: Domain) -> Result<Option<Tenant>, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            // Slow enough that concurrent callers overlap.
            if !self.fast {
                thread::sleep(Duration::from_millis(30));
            }
            let rows = self.rows.lock().unwrap();
            Ok(rows
                .iter()
                .find(|r| r.0 == host.as_str())
                .map(|r| tenant(&r.1, r.2)))
        }
    }

    fn lookup(
        reg: &TenantRegistry,
        db: &FakeDb,
        host: &str,
    ) -> Result<Arc<Tenant>, RegistryError<String>> {
        block_on(reg.lookup(host, |d| {
            let db = db.clone();
            async move { db.load(d).await }
        }))
    }

    fn long() -> Duration {
        Duration::from_secs(60)
    }

    fn config(max: u64, ttl: Duration, neg_ttl: Duration) -> RegistryConfig {
        RegistryConfig {
            max_entries: max,
            ttl,
            negative_max_entries: max,
            negative_ttl: neg_ttl,
        }
    }

    #[test]
    fn warm_host_costs_one_loader_call() {
        let db = FakeDb::with(&[("a.example.com", "a")]);
        let reg = TenantRegistry::new(config(100, long(), long()));
        for host in ["a.example.com", "A.Example.com:8080", "a.example.com."] {
            assert_eq!(lookup(&reg, &db, host).unwrap().id.as_str(), "a");
        }
        assert_eq!(db.calls(), 1);
    }

    #[test]
    fn unknown_host_is_negative_cached_with_its_own_ttl() {
        // Fast loader: the three lookups take microseconds, far inside the 400 ms negative TTL;
        // the 900 ms sleep is far beyond it.
        let mut db = FakeDb::with(&[]);
        db.fast = true;
        let reg = TenantRegistry::new(config(100, long(), Duration::from_millis(400)));
        for _ in 0..3 {
            assert!(matches!(
                lookup(&reg, &db, "nope.example.com"),
                Err(RegistryError::NotFound)
            ));
        }
        assert_eq!(db.calls(), 1);
        thread::sleep(Duration::from_millis(900));
        assert!(matches!(
            lookup(&reg, &db, "nope.example.com"),
            Err(RegistryError::NotFound)
        ));
        assert_eq!(db.calls(), 2);
    }

    #[test]
    fn positive_entries_expire_after_ttl() {
        let db = FakeDb::with(&[("a.example.com", "a")]);
        let reg = TenantRegistry::new(config(100, Duration::from_millis(150), long()));
        lookup(&reg, &db, "a.example.com").unwrap();
        thread::sleep(Duration::from_millis(250));
        lookup(&reg, &db, "a.example.com").unwrap();
        assert_eq!(db.calls(), 2);
    }

    #[test]
    fn concurrent_misses_run_one_loader_call() {
        const THREADS: usize = 16;
        let db = FakeDb::with(&[("a.example.com", "a")]);
        let reg = TenantRegistry::new(config(100, long(), long()));
        let barrier = Arc::new(Barrier::new(THREADS));
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                let (reg, db, barrier) = (reg.clone(), db.clone(), Arc::clone(&barrier));
                thread::spawn(move || {
                    barrier.wait();
                    lookup(&reg, &db, "a.example.com").map(|t| t.id.clone())
                })
            })
            .collect();
        for h in handles {
            assert_eq!(h.join().unwrap().unwrap().as_str(), "a");
        }
        assert_eq!(db.calls(), 1);
    }

    #[test]
    fn concurrent_misses_for_unknown_host_run_one_loader_call() {
        const THREADS: usize = 16;
        let db = FakeDb::with(&[]);
        let reg = TenantRegistry::new(config(100, long(), long()));
        let barrier = Arc::new(Barrier::new(THREADS));
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                let (reg, db, barrier) = (reg.clone(), db.clone(), Arc::clone(&barrier));
                thread::spawn(move || {
                    barrier.wait();
                    lookup(&reg, &db, "nope.example.com")
                })
            })
            .collect();
        for h in handles {
            let r = h.join().unwrap();
            assert!(matches!(r, Err(RegistryError::NotFound)), "{r:?}");
        }
        assert_eq!(db.calls(), 1);
    }

    #[test]
    fn cache_size_stays_bounded() {
        let rows: Vec<(String, String)> = (0..300)
            .map(|i| (format!("h{i}.example.com"), format!("t{i}")))
            .collect();
        let refs: Vec<(&str, &str)> = rows.iter().map(|(h, i)| (h.as_str(), i.as_str())).collect();
        let mut db = FakeDb::with(&refs);
        db.fast = true;
        let reg = TenantRegistry::new(config(10, long(), long()));
        for (host, _) in &rows {
            lookup(&reg, &db, host).unwrap();
        }
        for i in 0..300 {
            let _ = lookup(&reg, &db, &format!("unknown{i}.example.com"));
        }
        block_on(reg.run_pending_tasks());
        let (positive, negative) = (reg.entry_count(), reg.negative_entry_count());
        assert!(positive > 0 && positive <= 10, "positive: {positive}");
        assert!(negative > 0 && negative <= 10, "negative: {negative}");
    }

    #[test]
    fn invalidate_tenant_drops_every_host_and_refuses_suspended() {
        let db = FakeDb::with(&[
            ("a.example.com", "a"),
            ("www.a.example.com", "a"),
            ("b.example.com", "b"),
        ]);
        let reg = TenantRegistry::new(config(100, long(), long()));
        for h in ["a.example.com", "www.a.example.com", "b.example.com"] {
            lookup(&reg, &db, h).unwrap();
        }
        assert_eq!(db.calls(), 3);

        db.set_status("a", TenantStatus::Suspended);
        // Still cached until invalidated.
        assert!(lookup(&reg, &db, "a.example.com").is_ok());

        reg.invalidate_tenant(&TenantId::new("a").unwrap());
        for h in ["a.example.com", "www.a.example.com"] {
            assert!(matches!(
                lookup(&reg, &db, h),
                Err(RegistryError::NotServable(TenantStatus::Suspended))
            ));
        }
        assert_eq!(db.calls(), 5, "both hosts of tenant a reloaded");
        // Tenant b was not touched.
        lookup(&reg, &db, "b.example.com").unwrap();
        assert_eq!(db.calls(), 5);
    }

    type Lookup = Result<Arc<Tenant>, RegistryError<String>>;

    /// Starts a lookup of `host` on another thread whose loader reads the row, reports that it
    /// has read it, then waits for the returned sender before it returns the (now old) row.
    fn parked_lookup(
        reg: &TenantRegistry,
        db: &FakeDb,
        host: &'static str,
    ) -> (thread::JoinHandle<Lookup>, mpsc::Sender<()>) {
        let (read_tx, read_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (reg, db) = (reg.clone(), db.clone());
        let handle = thread::spawn(move || {
            block_on(reg.lookup(host, move |d| async move {
                let row = db.load(d).await;
                read_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                row
            }))
        });
        read_rx.recv().unwrap();
        (handle, release_tx)
    }

    #[test]
    fn load_running_during_invalidate_tenant_is_not_cached() {
        let mut db = FakeDb::with(&[("a.example.com", "a")]);
        db.fast = true;
        let reg = TenantRegistry::new(config(100, long(), long()));

        // The loader has read the tenant as active and is parked.
        let (parked, release) = parked_lookup(&reg, &db, "a.example.com");
        db.set_status("a", TenantStatus::Suspended);
        reg.invalidate_tenant(&TenantId::new("a").unwrap());
        release.send(()).unwrap();

        // The overlapping lookup may return what it read, but must not cache it.
        assert_eq!(parked.join().unwrap().unwrap().status, TenantStatus::Active);
        assert_eq!(db.calls(), 1);
        assert!(matches!(
            lookup(&reg, &db, "a.example.com"),
            Err(RegistryError::NotServable(TenantStatus::Suspended))
        ));
        assert_eq!(db.calls(), 2, "the next lookup called the loader again");
        // The reloaded (suspended) tenant is cached and still refused.
        assert!(matches!(
            lookup(&reg, &db, "a.example.com"),
            Err(RegistryError::NotServable(TenantStatus::Suspended))
        ));
        assert_eq!(db.calls(), 2);
    }

    #[test]
    fn lookup_started_after_invalidate_never_gets_the_older_load() {
        let mut db = FakeDb::with(&[("a.example.com", "a")]);
        db.fast = true;
        let reg = TenantRegistry::new(config(100, long(), long()));

        let (parked, release) = parked_lookup(&reg, &db, "a.example.com");
        db.set_status("a", TenantStatus::Suspended);
        reg.invalidate_tenant(&TenantId::new("a").unwrap());
        // Started after the invalidation; most likely joins the parked load as a waiter.
        let late = {
            let (reg, db) = (reg.clone(), db.clone());
            thread::spawn(move || lookup(&reg, &db, "a.example.com"))
        };
        thread::sleep(Duration::from_millis(100));
        release.send(()).unwrap();

        assert!(parked.join().unwrap().is_ok());
        let r = late.join().unwrap();
        assert!(
            matches!(r, Err(RegistryError::NotServable(TenantStatus::Suspended))),
            "{r:?}"
        );
        assert_eq!(db.calls(), 2);
    }

    #[test]
    fn unknown_host_load_running_during_forget_host_is_not_cached() {
        let mut db = FakeDb::with(&[]);
        db.fast = true;
        let reg = TenantRegistry::new(config(100, long(), long()));

        // The loader has seen no row for the host and is parked.
        let (parked, release) = parked_lookup(&reg, &db, "new.example.com");
        db.rows
            .lock()
            .unwrap()
            .push(("new.example.com".into(), "n".into(), TenantStatus::Active));
        block_on(reg.forget_host("new.example.com"));
        release.send(()).unwrap();

        assert!(matches!(
            parked.join().unwrap(),
            Err(RegistryError::NotFound)
        ));
        block_on(reg.run_pending_tasks());
        assert_eq!(reg.negative_entry_count(), 0);
        assert_eq!(
            lookup(&reg, &db, "new.example.com").unwrap().id.as_str(),
            "n"
        );
        assert_eq!(db.calls(), 2);
    }

    #[test]
    fn cached_non_servable_tenant_is_refused() {
        let db = FakeDb::with(&[("a.example.com", "a")]);
        db.set_status("a", TenantStatus::Blocked);
        let reg = TenantRegistry::new(config(100, long(), long()));
        for _ in 0..2 {
            assert!(matches!(
                lookup(&reg, &db, "a.example.com"),
                Err(RegistryError::NotServable(TenantStatus::Blocked))
            ));
        }
        assert_eq!(db.calls(), 1);
    }

    #[test]
    fn forget_host_clears_negative_entry() {
        let db = FakeDb::with(&[]);
        let reg = TenantRegistry::new(config(100, long(), long()));
        assert!(lookup(&reg, &db, "new.example.com").is_err());
        db.rows
            .lock()
            .unwrap()
            .push(("new.example.com".into(), "n".into(), TenantStatus::Active));
        assert!(lookup(&reg, &db, "new.example.com").is_err());
        block_on(reg.forget_host("new.example.com"));
        assert!(lookup(&reg, &db, "new.example.com").is_ok());
    }

    #[test]
    fn loader_errors_are_not_cached_and_invalid_hosts_skip_the_loader() {
        let reg = TenantRegistry::new(config(100, long(), long()));
        let calls = AtomicUsize::new(0);
        for _ in 0..2 {
            let r = block_on(reg.lookup("a.example.com", |_| async {
                calls.fetch_add(1, Ordering::SeqCst);
                Err::<Option<Tenant>, _>("db down".to_string())
            }));
            match r {
                Err(RegistryError::Loader(e)) => assert_eq!(e.inner(), "db down"),
                other => panic!("unexpected: {other:?}"),
            }
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        let r = block_on(reg.lookup("bad host!", |_| async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok::<Option<Tenant>, String>(None)
        }));
        assert!(matches!(r, Err(RegistryError::InvalidHost(_))));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn debug_output_hides_the_password() {
        let db = FakeDb::with(&[("a.example.com", "a")]);
        let reg = TenantRegistry::new(config(100, long(), long()));
        let t = lookup(&reg, &db, "a.example.com").unwrap();
        assert!(!format!("{t:?} {reg:?}").contains("pw\""));
    }
}
