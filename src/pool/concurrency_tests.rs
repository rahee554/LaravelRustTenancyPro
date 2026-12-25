use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

use super::tests::tenant;
use super::*;
use crate::tenant::Tenant;

/// Sink for the concurrency test: fails the test if a pool is unregistered while a thread still
/// holds a lease on it, or if more pools are registered than the limits allow.
struct CheckingSink {
    registered: Mutex<HashSet<String>>,
    /// Leases the test threads hold, per connection name. A thread counts its lease only after
    /// `acquire` returned and uncounts it before dropping it, so this is never above the
    /// budget's own count: a removal while this is non-zero is a removal of an in-use pool.
    held: Mutex<HashMap<String, u64>>,
    capacity: usize,
    peak: AtomicU64,
    violations: AtomicU64,
    /// Successful `unregister` calls: proves the run really evicted pools.
    unregisters: AtomicU64,
}

impl ConnectionSink for CheckingSink {
    fn register(&self, name: &str, _tenant: &Tenant, _max: u32) {
        let mut registered = self.registered.lock().unwrap();
        if !registered.insert(name.to_owned()) || registered.len() > self.capacity {
            self.violations.fetch_add(1, Ordering::SeqCst);
        }
        self.peak
            .fetch_max(registered.len() as u64, Ordering::SeqCst);
    }
    fn unregister(&self, name: &str) {
        self.unregisters.fetch_add(1, Ordering::SeqCst);
        let held = self.held.lock().unwrap().get(name).copied().unwrap_or(0);
        if held > 0 || !self.registered.lock().unwrap().remove(name) {
            self.violations.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[test]
fn concurrent_leases_never_exceed_limits_or_lose_an_in_use_pool() {
    const THREADS: usize = 16;
    const ROUNDS: usize = 2_000;
    const TENANTS: u64 = 20;
    // 2 per pool, 10 in total, at most 8 pools: 5 pools fit.
    let limits = PoolLimits::new(2, 10, 8).unwrap();
    let budget = PoolBudget::new(limits);
    let sink = Arc::new(CheckingSink {
        registered: Mutex::default(),
        held: Mutex::default(),
        capacity: limits.pool_capacity() as usize,
        peak: AtomicU64::new(0),
        violations: AtomicU64::new(0),
        unregisters: AtomicU64::new(0),
    });
    let tenants: Arc<Vec<Tenant>> =
        Arc::new((0..TENANTS).map(|i| tenant(&format!("t{i}"))).collect());
    let barrier = Arc::new(Barrier::new(THREADS));
    let granted = Arc::new(AtomicU64::new(0));
    let refused = Arc::new(AtomicU64::new(0));

    let handles: Vec<_> = (0..THREADS)
        .map(|n| {
            let (budget, sink, tenants, barrier, granted, refused) = (
                budget.clone(),
                Arc::clone(&sink),
                Arc::clone(&tenants),
                Arc::clone(&barrier),
                Arc::clone(&granted),
                Arc::clone(&refused),
            );
            thread::spawn(move || {
                let mut seed = 0x9E37_79B9_7F4A_7C15_u64 ^ (n as u64 + 1);
                barrier.wait();
                for _ in 0..ROUNDS {
                    // xorshift64
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    let t = &tenants[(seed % TENANTS) as usize];
                    match budget.acquire(t, &*sink) {
                        Ok(lease) => {
                            granted.fetch_add(1, Ordering::SeqCst);
                            let name = lease.connection_name().to_owned();
                            *sink.held.lock().unwrap().entry(name.clone()).or_default() += 1;
                            thread::yield_now();
                            *sink.held.lock().unwrap().get_mut(&name).unwrap() -= 1;
                            drop(lease);
                        }
                        Err(PoolError::Exhausted { open_pools }) => {
                            assert!(open_pools as usize <= sink.capacity);
                            refused.fetch_add(1, Ordering::SeqCst);
                        }
                        Err(PoolError::SettingsChanged | PoolError::EngineMismatch) => {
                            // Every tenant keeps the same settings and engine here, so this cannot
                            // happen.
                            sink.violations.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }

    assert_eq!(sink.violations.load(Ordering::SeqCst), 0);
    assert!(sink.peak.load(Ordering::SeqCst) <= limits.pool_capacity() as u64);
    let total = granted.load(Ordering::SeqCst) + refused.load(Ordering::SeqCst);
    assert_eq!(total, (THREADS * ROUNDS) as u64);
    assert!(granted.load(Ordering::SeqCst) > 0);
    assert!(
        sink.unregisters.load(Ordering::SeqCst) > 0,
        "no pool was evicted, so the run did not exercise eviction"
    );
    let stats = budget.stats();
    assert_eq!(stats.leases, 0);
    assert!(stats.reserved_connections <= u64::from(limits.max_total_connections()));
    assert_eq!(
        sink.registered.lock().unwrap().len(),
        stats.open_pools as usize,
        "sink and budget agree on the open pools"
    );
}
