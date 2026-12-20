//! Concurrency and pool-limit stress tests (spec section 19).
//!
//! The in-process test runs against the real `PoolBudget` with a counting sink and measures the
//! peak open pools and peak registered connections. It does not touch a database. The
//! cross-tenant rows check needs a live MySQL server and is `#[ignore]`d.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

use laravel_rust_tenancy_pro::pool::{ConnectionSink, PoolBudget, PoolError, PoolLimits};
use laravel_rust_tenancy_pro::{
    DatabaseName, Secret, Tenant, TenantDatabase, TenantId, TenantStatus,
};

fn tenant(i: usize) -> Tenant {
    Tenant {
        id: TenantId::new(format!("t{i}")).unwrap(),
        status: TenantStatus::Active,
        database: TenantDatabase {
            host: "127.0.0.1".into(),
            name: DatabaseName::new(format!("tenant_t{i}")).unwrap(),
            username: "app".into(),
            password: Secret::new("stress-test-password"),
        },
    }
}

/// Counts registered pools and the connections they may open; records the peaks.
#[derive(Default)]
struct CountingSink {
    open: Mutex<HashSet<String>>,
    connections: AtomicU64,
    peak_pools: AtomicU64,
    peak_connections: AtomicU64,
    violations: AtomicU64,
}

impl ConnectionSink for CountingSink {
    fn register(&self, name: &str, _tenant: &Tenant, max: u32) {
        let mut open = self.open.lock().unwrap();
        if !open.insert(name.to_owned()) {
            self.violations.fetch_add(1, Ordering::SeqCst);
        }
        let conns = self.connections.fetch_add(u64::from(max), Ordering::SeqCst) + u64::from(max);
        self.peak_pools
            .fetch_max(open.len() as u64, Ordering::SeqCst);
        self.peak_connections.fetch_max(conns, Ordering::SeqCst);
    }
    fn unregister(&self, name: &str) {
        if !self.open.lock().unwrap().remove(name) {
            self.violations.fetch_add(1, Ordering::SeqCst);
        }
        // Every pool registers with the same per-pool maximum, taken from the limits below.
        self.connections.fetch_sub(PER_POOL, Ordering::SeqCst);
    }
}

const PER_POOL: u64 = 5;
const MAX_TOTAL: u32 = 50;
const MAX_POOLS: u32 = 100;
const ROUNDS: usize = 200;

fn stress(tenants: usize, threads: usize) {
    let limits = PoolLimits::new(PER_POOL as u32, MAX_TOTAL, MAX_POOLS).unwrap();
    let budget = PoolBudget::new(limits);
    let sink = Arc::new(CountingSink::default());
    let all: Arc<Vec<Tenant>> = Arc::new((0..tenants).map(tenant).collect());
    let barrier = Arc::new(Barrier::new(threads));
    let (granted, refused) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let misrouted = Arc::new(AtomicU64::new(0));

    let handles: Vec<_> = (0..threads)
        .map(|n| {
            let (budget, sink, all, barrier) = (
                budget.clone(),
                Arc::clone(&sink),
                Arc::clone(&all),
                Arc::clone(&barrier),
            );
            let (granted, refused, misrouted) = (
                Arc::clone(&granted),
                Arc::clone(&refused),
                Arc::clone(&misrouted),
            );
            thread::spawn(move || {
                let mut seed = 0x9E37_79B9_7F4A_7C15_u64 ^ (n as u64 + 1);
                barrier.wait();
                for _ in 0..ROUNDS {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    let t = &all[(seed % all.len() as u64) as usize];
                    match budget.acquire(t, &*sink) {
                        Ok(lease) => {
                            granted.fetch_add(1, Ordering::SeqCst);
                            // The lease must name this tenant's own connection and no other.
                            if lease.connection_name() != format!("tenant:{}", t.id.as_str())
                                || lease.tenant() != &t.id
                            {
                                misrouted.fetch_add(1, Ordering::SeqCst);
                            }
                            thread::yield_now();
                        }
                        Err(PoolError::Exhausted { .. }) => {
                            refused.fetch_add(1, Ordering::SeqCst);
                        }
                        Err(PoolError::SettingsChanged) => {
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

    let peak_pools = sink.peak_pools.load(Ordering::SeqCst);
    let peak_conns = sink.peak_connections.load(Ordering::SeqCst);
    let stats = budget.stats();
    println!(
        "MEASURED tenants={tenants} threads={threads} acquires={} granted={} refused={} \
         peak_open_pools={peak_pools} (limit {}) peak_registered_connections={peak_conns} \
         (limit TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS={MAX_TOTAL}) final_open_pools={} final_leases={}",
        threads * ROUNDS,
        granted.load(Ordering::SeqCst),
        refused.load(Ordering::SeqCst),
        limits.pool_capacity(),
        stats.open_pools,
        stats.leases,
    );

    assert_eq!(sink.violations.load(Ordering::SeqCst), 0);
    assert_eq!(
        misrouted.load(Ordering::SeqCst),
        0,
        "a lease named another tenant's connection"
    );
    assert!(peak_pools <= u64::from(limits.pool_capacity()));
    assert!(
        peak_conns <= u64::from(MAX_TOTAL),
        "connections exceeded the total limit"
    );
    assert!(granted.load(Ordering::SeqCst) > 0);
    assert_eq!(stats.leases, 0, "every lease was released");
    assert_eq!(sink.open.lock().unwrap().len(), stats.open_pools as usize);
}

#[test]
fn ten_concurrent_tenants_stay_within_pool_limits() {
    stress(10, 16);
}

#[test]
fn hundred_concurrent_tenants_stay_within_pool_limits() {
    stress(100, 32);
}

/// Cross-tenant row isolation needs a real MySQL server with one database per tenant.
#[test]
#[ignore = "needs live MySQL: FEAT-004-F3 blocked"]
fn live_mysql_concurrent_tenants_see_only_their_own_rows() {
    let url = std::env::var("TENANCY_PRO_TEST_MYSQL_URL").expect(
        "TENANCY_PRO_TEST_MYSQL_URL is not set: this test needs a live MySQL server and cannot pass without one",
    );
    // The query side is not written yet: it needs the framework database API checked against
    // laravel-rust 0.3.0 once a server is available. Fail rather than pass without a check.
    panic!(
        "live MySQL cross-tenant rows check is not implemented yet (url set: {} chars)",
        url.len()
    );
}
