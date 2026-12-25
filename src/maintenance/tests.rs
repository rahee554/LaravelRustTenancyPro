//! Maintenance values, the snapshot's scope rules, and the cache (without a framework).

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread;
use std::time::Duration;

use super::*;
use crate::tenant::TenantStatus;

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

fn id(value: &str) -> TenantId {
    TenantId::new(value).expect("valid id")
}

fn state(message: &str) -> MaintenanceState {
    MaintenanceState::new(Some(message.to_owned()), Some(120), 1_700_000_000).expect("valid")
}

#[test]
fn scope_keys_round_trip_and_nothing_else_parses() {
    for scope in [
        MaintenanceScope::Tenant(id("acme")),
        MaintenanceScope::AllTenants,
        MaintenanceScope::Central,
    ] {
        assert_eq!(MaintenanceScope::from_key(&scope.key()), Ok(scope));
    }
    assert_eq!(MaintenanceScope::Tenant(id("acme")).key(), "tenant:acme");
    assert_eq!(MaintenanceScope::AllTenants.key(), "all");
    assert_eq!(MaintenanceScope::Central.key(), "central");
    for bad in [
        "ALL",
        "Central",
        "",
        "tenant:",
        "tenant:Bad.Id",
        "acme",
        " all",
    ] {
        assert!(MaintenanceScope::from_key(bad).is_err(), "{bad:?}");
    }
}

/// Maintenance is a separate state, not a status: no status spells it, and an active tenant
/// stays active (servable) while it is in maintenance.
#[test]
fn maintenance_is_not_a_tenant_status() {
    assert!("maintenance".parse::<TenantStatus>().is_err());
    let snapshot =
        MaintenanceSnapshot::from_entries([(MaintenanceScope::Tenant(id("acme")), state("down"))]);
    assert!(snapshot.for_tenant(&id("acme")).is_some());
    assert!(TenantStatus::Active.is_servable());
}

#[test]
fn messages_and_retry_after_are_checked_without_echoing_the_text() {
    let long = "x".repeat(MAX_MESSAGE_CHARS + 1);
    for bad in ["", "   ", long.as_str(), "line\nbreak", "esc\u{1b}[31m"] {
        let err = MaintenanceState::new(Some(bad.to_owned()), None, 0).unwrap_err();
        assert!(
            matches!(err, MaintenanceError::InvalidMessage(_)),
            "{bad:?}"
        );
        if bad.len() > 3 {
            assert!(!err.to_string().contains(bad), "{err}");
        }
    }
    let ok = "y".repeat(MAX_MESSAGE_CHARS);
    assert!(MaintenanceState::new(Some(ok), None, 0).is_ok());
    for bad in [0, MAX_RETRY_AFTER_SECONDS + 1] {
        assert_eq!(
            MaintenanceState::new(None, Some(bad), 0),
            Err(MaintenanceError::InvalidRetryAfter(bad))
        );
    }
    let default = MaintenanceState::new(None, None, 0).expect("valid");
    assert_eq!(default.body(), DEFAULT_MAINTENANCE_MESSAGE);
    assert_eq!(default.retry_after(), DEFAULT_RETRY_AFTER_SECONDS);
}

#[test]
fn a_tenant_entry_wins_and_all_tenants_covers_every_tenant_but_not_central() {
    let mut snapshot = MaintenanceSnapshot::default();
    snapshot.insert(MaintenanceScope::AllTenants, state("everyone"));
    snapshot.insert(MaintenanceScope::Tenant(id("acme")), state("acme only"));
    assert_eq!(
        snapshot.for_tenant(&id("acme")).unwrap().body(),
        "acme only"
    );
    assert_eq!(
        snapshot.for_tenant(&id("globex")).unwrap().body(),
        "everyone"
    );
    assert!(snapshot.central().is_none());

    let central_only = MaintenanceSnapshot::from_entries([(MaintenanceScope::Central, state("c"))]);
    assert!(central_only.for_tenant(&id("acme")).is_none());
    assert!(central_only.central().is_some());
}

#[test]
fn the_cache_loads_once_per_ttl_and_reloads_after_invalidate() {
    let store = Arc::new(MemoryMaintenanceStore::new());
    let cache = MaintenanceCache::new(store.clone(), Duration::from_secs(3600));
    assert_eq!(block_on(cache.tenant(&id("acme"))), Ok(None));
    assert_eq!(block_on(cache.tenant(&id("globex"))), Ok(None));
    assert_eq!(store.loads(), 1);

    block_on(store.put(&MaintenanceScope::AllTenants, &state("down"))).unwrap();
    // Still the cached snapshot until this process invalidates it (or the TTL ends).
    assert_eq!(block_on(cache.tenant(&id("acme"))), Ok(None));
    cache.invalidate();
    assert_eq!(block_on(cache.tenant(&id("acme"))), Ok(Some(state("down"))));
    assert_eq!(store.loads(), 2);
}

#[test]
fn the_central_helper_answers_true_false_and_fails_closed() {
    let store = Arc::new(MemoryMaintenanceStore::new());
    let cache = MaintenanceCache::new(store.clone(), Duration::from_secs(3600));
    assert!(!block_on(cache.is_central_in_maintenance()));

    block_on(store.put(&MaintenanceScope::Central, &state("central"))).unwrap();
    cache.invalidate();
    assert!(block_on(cache.is_central_in_maintenance()));

    // Tenant maintenance never puts the central application down.
    block_on(store.remove(&MaintenanceScope::Central)).unwrap();
    block_on(store.put(&MaintenanceScope::AllTenants, &state("tenants"))).unwrap();
    cache.invalidate();
    assert!(!block_on(cache.is_central_in_maintenance()));

    // A table that cannot be read: not cached, and the helper says "in maintenance".
    store.set_failing(true);
    cache.invalidate();
    assert!(block_on(cache.is_central_in_maintenance()));
    assert!(block_on(cache.central()).is_err());
    store.set_failing(false);
    assert!(!block_on(cache.is_central_in_maintenance()));
}
