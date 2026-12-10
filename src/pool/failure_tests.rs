//! Failure paths: panics, poisoned locks, refusals and long register/evict runs.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};

use super::tests::{RecordingSink, id, tenant};
use super::*;
use crate::tenant::Tenant;

/// Counts registrations and removals; keeps the set of names currently registered.
#[derive(Default)]
struct CountingSink {
    inner: RecordingSink,
    registers: AtomicU64,
    unregisters: AtomicU64,
    /// Host of the tenant passed to the latest `register`.
    last_host: std::sync::Mutex<Option<String>>,
}

impl ConnectionSink for CountingSink {
    fn register(&self, name: &str, tenant: &Tenant, max: u32) {
        self.registers.fetch_add(1, Ordering::SeqCst);
        *self.last_host.lock().unwrap() = Some(tenant.database.host.clone());
        self.inner.register(name, tenant, max);
    }
    fn unregister(&self, name: &str) {
        self.unregisters.fetch_add(1, Ordering::SeqCst);
        self.inner.unregister(name);
    }
}

/// Panics in `register`, which `acquire` calls while it holds the budget lock.
struct PanickingSink;

impl ConnectionSink for PanickingSink {
    fn register(&self, _name: &str, _tenant: &Tenant, _max: u32) {
        panic!("sink register failed");
    }
    fn unregister(&self, _name: &str) {}
}

#[test]
fn a_panic_while_holding_a_lease_releases_it() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let sink = RecordingSink::default();
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _lease = budget.acquire(&tenant("a"), &sink).unwrap();
        assert_eq!(budget.leases(&id("a")), 1);
        panic!("work failed while the lease was held");
    }));
    assert!(result.is_err());
    assert_eq!(budget.stats().leases, 0, "the unwind dropped the lease");
    assert!(budget.evict(&id("a"), &sink), "the idle pool is evictable");
    assert!(!sink.has("tenant:a"));
    assert_eq!(budget.stats().open_pools, 0);
}

#[test]
fn a_panicking_sink_poisons_the_lock_but_the_budget_keeps_working() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let sink = RecordingSink::default();
    let kept = budget.acquire(&tenant("a"), &sink).unwrap();

    let result = catch_unwind(AssertUnwindSafe(|| {
        let _ = budget.acquire(&tenant("b"), &PanickingSink);
    }));
    assert!(result.is_err(), "the sink panic reached the caller");

    // The panic happened under the lock, before the pool was recorded.
    assert!(!budget.is_open(&id("b")));
    let stats = budget.stats();
    assert_eq!(stats.open_pools, 1);
    assert_eq!(stats.leased_pools, 1);
    assert_eq!(stats.leases, 1);
    assert_eq!(stats.reserved_connections, 3);

    // Later calls still work, including a successful registration and a lease drop.
    let b = budget.acquire(&tenant("b"), &sink).unwrap();
    assert_eq!(budget.stats().open_pools, 2);
    drop(b);
    drop(kept);
    assert_eq!(budget.stats().leases, 0);
}

#[test]
fn exhausted_leaves_the_state_unchanged() {
    let budget = PoolBudget::new(PoolLimits::new(3, 3, 1).unwrap());
    let sink = CountingSink::default();
    let _a = budget.acquire(&tenant("a"), &sink).unwrap();
    let before = budget.stats();

    assert_eq!(
        budget.acquire(&tenant("b"), &sink).unwrap_err(),
        PoolError::Exhausted { open_pools: 1 }
    );
    assert_eq!(budget.stats(), before);
    assert_eq!(budget.stats().open_pools, 1);
    assert!(!budget.is_open(&id("b")));
    assert_eq!(sink.registers.load(Ordering::SeqCst), 1, "only `a`");
    assert_eq!(sink.unregisters.load(Ordering::SeqCst), 0);
    assert!(!sink.inner.has("tenant:b"));
}

#[test]
fn register_and_evict_cycles_keep_the_accounting_exact() {
    let budget = PoolBudget::new(PoolLimits::new(2, 4, 10).unwrap());
    assert_eq!(budget.limits().pool_capacity(), 2);
    let sink = CountingSink::default();
    let tenants = ["a", "b", "c", "d"].map(tenant);
    for i in 0..200_usize {
        let t = &tenants[(i * 7 + i / 3) % tenants.len()];
        let lease = budget.acquire(t, &sink).unwrap();
        drop(lease);
        if i % 3 == 0 {
            budget.evict(&t.id, &sink);
        }
        assert!(budget.stats().open_pools <= 2);
    }
    let stats = budget.stats();
    let registered = sink.inner.registered.lock().unwrap().len() as u64;
    let balance = sink.registers.load(Ordering::SeqCst) - sink.unregisters.load(Ordering::SeqCst);
    assert_eq!(u64::from(stats.open_pools), registered);
    assert_eq!(registered, balance);
    assert_eq!(stats.leases, 0);
    assert_eq!(stats.leased_pools, 0);
    assert_eq!(stats.reserved_connections, registered * 2);
    assert!(sink.unregisters.load(Ordering::SeqCst) > 0);
}

#[test]
fn changed_settings_re_register_an_idle_pool() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let sink = CountingSink::default();
    drop(budget.acquire(&tenant("a"), &sink).unwrap());

    let mut changed = tenant("a");
    changed.database.host = "10.0.0.9".into();
    let lease = budget.acquire(&changed, &sink).unwrap();
    assert_eq!(lease.connection_name(), "tenant:a");
    assert_eq!(sink.registers.load(Ordering::SeqCst), 2, "registered again");
    assert_eq!(sink.unregisters.load(Ordering::SeqCst), 1);
    assert_eq!(
        sink.inner.events.lock().unwrap().clone(),
        vec!["+tenant:a", "-tenant:a", "+tenant:a"]
    );
    assert_eq!(sink.last_host.lock().unwrap().as_deref(), Some("10.0.0.9"));
    assert_eq!(budget.stats().open_pools, 1);
    assert_eq!(budget.stats().leases, 1);

    // Same settings again: reused, no new registration.
    drop(budget.acquire(&changed, &sink).unwrap());
    assert_eq!(sink.registers.load(Ordering::SeqCst), 2);
}

#[test]
fn changed_settings_wait_while_the_pool_is_leased() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let sink = CountingSink::default();
    let first = budget.acquire(&tenant("a"), &sink).unwrap();

    let mut changed = tenant("a");
    changed.database.password = crate::secret::Secret::new("rotated");
    let before = budget.stats();
    assert_eq!(
        budget.acquire(&changed, &sink).unwrap_err(),
        PoolError::SettingsChanged
    );
    assert_eq!(budget.stats(), before, "open pools and stats unchanged");
    assert_eq!(budget.stats().open_pools, 1);
    assert_eq!(sink.registers.load(Ordering::SeqCst), 1, "pool kept");
    assert_eq!(sink.unregisters.load(Ordering::SeqCst), 0);
    assert_eq!(budget.leases(&id("a")), 1);

    // Once idle, the next acquire with the new settings replaces the pool.
    drop(first);
    drop(budget.acquire(&changed, &sink).unwrap());
    assert_eq!(sink.registers.load(Ordering::SeqCst), 2);
    assert_eq!(sink.unregisters.load(Ordering::SeqCst), 1);
}
