use std::collections::HashSet;
use std::sync::Mutex;

use super::*;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

pub(crate) fn tenant(id: &str) -> Tenant {
    Tenant {
        id: TenantId::new(id).unwrap(),
        status: TenantStatus::Active,
        database: TenantDatabase {
            host: "127.0.0.1".into(),
            name: DatabaseName::new(format!("tenant_{}", id.replace('-', "_"))).unwrap(),
            username: "app".into(),
            password: Secret::new("pool-test-password"),
            engine: None,
        },
    }
}

/// Records registrations; checks there is never a double registration or a stray removal.
#[derive(Default)]
pub(crate) struct RecordingSink {
    pub(crate) registered: Mutex<HashSet<String>>,
    pub(crate) events: Mutex<Vec<String>>,
}

impl ConnectionSink for RecordingSink {
    fn register(&self, name: &str, _tenant: &Tenant, _max: u32) {
        assert!(
            self.registered.lock().unwrap().insert(name.to_owned()),
            "{name} registered twice"
        );
        self.events.lock().unwrap().push(format!("+{name}"));
    }
    fn unregister(&self, name: &str) {
        assert!(
            self.registered.lock().unwrap().remove(name),
            "{name} unregistered but was not registered"
        );
        self.events.lock().unwrap().push(format!("-{name}"));
    }
}

impl RecordingSink {
    pub(super) fn has(&self, name: &str) -> bool {
        self.registered.lock().unwrap().contains(name)
    }
}

pub(super) fn id(s: &str) -> TenantId {
    TenantId::new(s).unwrap()
}

#[test]
fn limits_follow_the_boot_rules() {
    assert_eq!(
        PoolLimits::new(0, 10, 1),
        Err(PoolLimitsError::NoConnectionsPerPool)
    );
    assert_eq!(
        PoolLimits::new(10, 5, 1),
        Err(PoolLimitsError::TotalBelowOnePool)
    );
    assert_eq!(
        PoolLimits::new(1, 1, 0),
        Err(PoolLimitsError::NoActivePools)
    );
    // Defaults from config.rs: 3 per pool, 300 total, 100 pools.
    assert_eq!(PoolLimits::new(3, 300, 100).unwrap().pool_capacity(), 100);
    // The total connection budget binds first.
    assert_eq!(PoolLimits::new(3, 10, 100).unwrap().pool_capacity(), 3);
    // The pool count binds first.
    assert_eq!(PoolLimits::new(3, 300, 2).unwrap().pool_capacity(), 2);
}

#[test]
fn same_tenant_shares_one_pool_and_counts_leases() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let sink = RecordingSink::default();
    let a1 = budget.acquire(&tenant("a"), &sink).unwrap();
    let a2 = budget.acquire(&tenant("a"), &sink).unwrap();
    assert_eq!(a1.connection_name(), "tenant:a");
    assert_eq!(a2.connection_name(), "tenant:a");
    assert_eq!(budget.leases(&id("a")), 2);
    assert_eq!(*sink.events.lock().unwrap(), vec!["+tenant:a"]);
    drop(a1);
    assert_eq!(budget.leases(&id("a")), 1);
    drop(a2);
    assert_eq!(budget.leases(&id("a")), 0);
    assert!(
        budget.is_open(&id("a")),
        "an idle pool stays open until evicted"
    );
}

#[test]
fn clones_for_http_and_queue_share_one_budget() {
    // The HTTP layer and the queue runtime each hold a clone; both must see one state.
    let http = PoolBudget::new(PoolLimits::new(3, 300, 1).unwrap());
    let queue = http.clone();
    let sink = RecordingSink::default();
    let lease = http.acquire(&tenant("a"), &sink).unwrap();
    assert_eq!(queue.leases(&id("a")), 1);
    assert!(queue.is_open(&id("a")));
    // The single pool slot is leased by HTTP, so the queue cannot evict it.
    assert!(matches!(
        queue.acquire(&tenant("b"), &sink),
        Err(PoolError::Exhausted { .. })
    ));
    drop(lease);
}

#[test]
fn max_active_pools_is_enforced() {
    // 2 pools at most (TENANCY_PRO_MAX_ACTIVE_POOLS); connections are not the limit.
    let budget = PoolBudget::new(PoolLimits::new(3, 300, 2).unwrap());
    let sink = RecordingSink::default();
    let _a = budget.acquire(&tenant("a"), &sink).unwrap();
    let _b = budget.acquire(&tenant("b"), &sink).unwrap();
    assert_eq!(
        budget.acquire(&tenant("c"), &sink).unwrap_err(),
        PoolError::Exhausted { open_pools: 2 }
    );
    assert!(!sink.has("tenant:c"));
    assert_eq!(budget.stats().open_pools, 2);
}

#[test]
fn max_total_connections_is_enforced() {
    // 3 per pool, 7 in total: only 2 pools fit (6 <= 7, 9 > 7), although 100 pools may be active.
    let budget = PoolBudget::new(PoolLimits::new(3, 7, 100).unwrap());
    let sink = RecordingSink::default();
    let _a = budget.acquire(&tenant("a"), &sink).unwrap();
    let _b = budget.acquire(&tenant("b"), &sink).unwrap();
    assert!(matches!(
        budget.acquire(&tenant("c"), &sink),
        Err(PoolError::Exhausted { .. })
    ));
    let stats = budget.stats();
    assert_eq!(stats.reserved_connections, 6);
    assert!(stats.reserved_connections <= 7);
}

#[test]
fn lru_eviction_skips_a_pool_with_an_active_lease() {
    let budget = PoolBudget::new(PoolLimits::new(3, 300, 2).unwrap());
    let sink = RecordingSink::default();

    // `a` is leased first, so it is the least recently used pool from here on.
    let a = budget.acquire(&tenant("a"), &sink).unwrap();
    drop(budget.acquire(&tenant("b"), &sink).unwrap());

    // Full. `a` is older than `b` but in use: `b` must go, `a` must stay.
    let c = budget.acquire(&tenant("c"), &sink).unwrap();
    assert!(sink.has("tenant:a"), "the in-use pool was removed");
    assert!(budget.is_open(&id("a")));
    assert!(!sink.has("tenant:b"));
    assert!(!budget.is_open(&id("b")));
    assert_eq!(c.connection_name(), "tenant:c");

    // Every pool is leased: nothing may be evicted, the new tenant is refused.
    assert!(matches!(
        budget.acquire(&tenant("d"), &sink),
        Err(PoolError::Exhausted { open_pools: 2 })
    ));
    assert!(sink.has("tenant:a") && sink.has("tenant:c"));

    // An explicit eviction also refuses a leased pool.
    assert!(!budget.evict(&id("a"), &sink));
    assert!(sink.has("tenant:a"));

    // Once `a` is released it is the LRU idle pool and the next tenant replaces it.
    drop(a);
    let _d = budget.acquire(&tenant("d"), &sink).unwrap();
    assert!(!sink.has("tenant:a"));
    assert!(sink.has("tenant:c"), "leased pool `c` kept");
    assert_eq!(
        *sink.events.lock().unwrap(),
        vec![
            "+tenant:a",
            "+tenant:b",
            "-tenant:b",
            "+tenant:c",
            "-tenant:a",
            "+tenant:d"
        ]
    );
}

#[test]
fn lru_order_follows_last_use() {
    let budget = PoolBudget::new(PoolLimits::new(1, 3, 3).unwrap());
    let sink = RecordingSink::default();
    for t in ["a", "b", "c"] {
        drop(budget.acquire(&tenant(t), &sink).unwrap());
    }
    // Touch `a`: `b` becomes the least recently used.
    drop(budget.acquire(&tenant("a"), &sink).unwrap());
    drop(budget.acquire(&tenant("d"), &sink).unwrap());
    assert!(!budget.is_open(&id("b")));
    for t in ["a", "c", "d"] {
        assert!(budget.is_open(&id(t)), "{t}");
    }
}

#[test]
fn evict_removes_an_idle_pool() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let sink = RecordingSink::default();
    drop(budget.acquire(&tenant("a"), &sink).unwrap());
    assert!(budget.evict(&id("a"), &sink));
    assert!(!sink.has("tenant:a"));
    assert!(!budget.evict(&id("a"), &sink), "already gone");
}

#[test]
fn debug_output_has_no_credentials() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let sink = RecordingSink::default();
    let lease = budget.acquire(&tenant("a"), &sink).unwrap();
    let text = format!(
        "{budget:?} {lease:?} {}",
        PoolError::Exhausted { open_pools: 1 }
    );
    assert!(!text.contains("pool-test-password"), "{text}");
}

#[test]
fn changed_settings_replace_an_idle_pool() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let sink = RecordingSink::default();
    drop(budget.acquire(&tenant("a"), &sink).unwrap());

    let mut moved = tenant("a");
    moved.database.host = "db2.internal".into();
    let lease = budget.acquire(&moved, &sink).unwrap();
    assert_eq!(lease.connection_name(), "tenant:a");
    assert_eq!(
        *sink.events.lock().unwrap(),
        vec!["+tenant:a", "-tenant:a", "+tenant:a"],
        "unregister, then register again"
    );
    assert_eq!(budget.stats().open_pools, 1);
    assert_eq!(budget.leases(&id("a")), 1);

    // A new password alone is also a change.
    drop(lease);
    let mut rotated = moved.clone();
    rotated.database.password = Secret::new("rotated-password");
    drop(budget.acquire(&rotated, &sink).unwrap());
    assert_eq!(sink.events.lock().unwrap().len(), 5);
    // The same settings again reuse the pool.
    drop(budget.acquire(&rotated, &sink).unwrap());
    assert_eq!(sink.events.lock().unwrap().len(), 5);
}

#[test]
fn changed_settings_with_a_lease_keep_the_old_pool() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let sink = RecordingSink::default();
    let lease = budget.acquire(&tenant("a"), &sink).unwrap();

    let mut moved = tenant("a");
    moved.database.name = DatabaseName::new("tenant_other").unwrap();
    assert_eq!(
        budget.acquire(&moved, &sink).unwrap_err(),
        PoolError::SettingsChanged
    );
    assert!(budget.is_open(&id("a")));
    assert!(sink.has("tenant:a"));
    assert_eq!(budget.leases(&id("a")), 1);
    assert_eq!(*sink.events.lock().unwrap(), vec!["+tenant:a"]);

    // Once the work is done, the new settings take effect.
    drop(lease);
    drop(budget.acquire(&moved, &sink).unwrap());
    assert_eq!(
        *sink.events.lock().unwrap(),
        vec!["+tenant:a", "-tenant:a", "+tenant:a"]
    );
}
