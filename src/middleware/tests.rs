use std::sync::Arc;

use super::*;
use crate::pool::tests::{RecordingSink, tenant};
use crate::pool::{PoolBudget, PoolError, PoolLimits};
use crate::tenant::{Tenant, TenantStatus};

fn budget() -> PoolBudget {
    PoolBudget::new(PoolLimits::new(3, 300, 100).unwrap())
}

#[test]
fn missing_tenant_context_is_an_error_and_touches_nothing() {
    let (pools, sink) = (budget(), RecordingSink::default());
    let err = route(None, &pools, &sink).unwrap_err();
    assert_eq!(err, RoutingError::MissingTenant);
    assert_eq!(err.status(), 404);
    assert!(sink.events.lock().unwrap().is_empty(), "nothing registered");
    assert_eq!(pools.stats().open_pools, 0);
}

#[test]
fn tenant_context_routes_to_its_own_connection() {
    let (pools, sink) = (budget(), RecordingSink::default());
    let a = TenantContext::new(Arc::new(tenant("a")));
    let b = TenantContext::new(Arc::new(tenant("b")));
    let la = route(Some(&a), &pools, &sink).unwrap();
    let lb = route(Some(&b), &pools, &sink).unwrap();
    assert_eq!(la.connection_name(), "tenant:a");
    assert_eq!(lb.connection_name(), "tenant:b");
    assert_eq!(la.tenant().as_str(), "a");
}

#[test]
fn non_servable_tenant_is_refused() {
    let (pools, sink) = (budget(), RecordingSink::default());
    let mut t = tenant("a");
    t.status = TenantStatus::Suspended;
    let err = route(Some(&TenantContext::new(Arc::new(t))), &pools, &sink).unwrap_err();
    assert_eq!(err, RoutingError::NotServable(TenantStatus::Suspended));
    assert_eq!(err.status(), 404);
    assert!(sink.events.lock().unwrap().is_empty());
}

/// Every status of a shared tenant: it has no database of its own, so it never gets a pool.
#[test]
fn a_shared_tenant_never_gets_a_pool() {
    for status in [
        TenantStatus::Active,
        TenantStatus::Inactive,
        TenantStatus::Suspended,
        TenantStatus::Blocked,
    ] {
        let (pools, sink) = (budget(), RecordingSink::default());
        let context = TenantContext::new(Arc::new(Tenant::shared(tenant("a").id, status)));
        let err = route(Some(&context), &pools, &sink).unwrap_err();
        let expected = match status {
            TenantStatus::Active => RoutingError::InvalidSettings,
            _ => RoutingError::NotServable(status),
        };
        assert_eq!(err, expected);
        assert!(sink.events.lock().unwrap().is_empty(), "{status:?}");
        assert_eq!(pools.stats().open_pools, 0);
    }
}

#[test]
fn exhausted_budget_is_503_and_messages_hold_no_credentials() {
    let pools = PoolBudget::new(PoolLimits::new(1, 1, 1).unwrap());
    let sink = RecordingSink::default();
    let a = TenantContext::new(Arc::new(tenant("a")));
    let _held = route(Some(&a), &pools, &sink).unwrap();
    let b = TenantContext::new(Arc::new(tenant("b")));
    let before = pools.stats();
    let err = route(Some(&b), &pools, &sink).unwrap_err();
    assert_eq!(
        err,
        RoutingError::Pool(PoolError::Exhausted { open_pools: 1 })
    );
    assert_eq!(err.status(), 503);
    assert_eq!(pools.stats(), before, "the refusal changed nothing");
    let text = format!("{err} {err:?} {a:?}");
    assert!(!text.contains("pool-test-password"), "{text}");
}

#[test]
fn settings_changed_under_a_lease_is_503_with_its_own_message() {
    let (pools, sink) = (budget(), RecordingSink::default());
    let _held = route(
        Some(&TenantContext::new(Arc::new(tenant("a")))),
        &pools,
        &sink,
    )
    .unwrap();
    let mut moved = tenant("a");
    moved.database.host = "other-host".into();
    let err = route(Some(&TenantContext::new(Arc::new(moved))), &pools, &sink).unwrap_err();
    assert_eq!(err, RoutingError::Pool(PoolError::SettingsChanged));
    assert_eq!(err.status(), 503);
    assert_eq!(err.to_string(), PoolError::SettingsChanged.to_string());
    assert_ne!(
        err.to_string(),
        PoolError::Exhausted { open_pools: 1 }.to_string(),
        "its own message, not the exhausted one"
    );
    assert!(!err.to_string().contains("other-host"));
}

#[test]
fn invalid_settings_is_500_with_a_fixed_message() {
    let err = RoutingError::InvalidSettings;
    assert_eq!(err.status(), 500);
    assert_eq!(err.to_string(), "tenant database settings are invalid");
}
