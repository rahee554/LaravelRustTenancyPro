//! Request to connection routing. A request runs on its own tenant's connection, and a request with
//! no servable tenant never reaches the central database or another tenant's pool.

use std::cell::RefCell;

use laravel_rust_tenancy_pro::middleware::{RoutingError, route};
use laravel_rust_tenancy_pro::pool::{
    ConnectionSink, PoolBudget, PoolLimits, tenant_connection_name,
};
use laravel_rust_tenancy_pro::{Tenant, TenantContext};

use super::support::{ACME, GLOBEX, active_context, scope_of};

/// Records every connection the budget registers: (connection name, tenant id).
#[derive(Default)]
struct Recorder {
    registered: RefCell<Vec<(String, String)>>,
}

impl ConnectionSink for Recorder {
    fn register(&self, name: &str, tenant: &Tenant, _max_connections: u32) {
        self.registered
            .borrow_mut()
            .push((name.to_owned(), tenant.id.as_str().to_owned()));
    }

    fn unregister(&self, _name: &str) {}
}

fn budget() -> PoolBudget {
    PoolBudget::new(PoolLimits::new(4, 8, 4).expect("limits"))
}

#[test]
fn a_request_with_no_tenant_never_reaches_a_connection() {
    let positive_ctx = active_context(ACME);
    assert!(
        route(Some(&positive_ctx), &budget(), &Recorder::default()).is_ok(),
        "positive control"
    );
    let pools = budget();
    let sink = Recorder::default();
    let refused = route(None, &pools, &sink);
    assert!(
        matches!(refused, Err(RoutingError::MissingTenant)),
        "no context must be refused, not routed to the central connection"
    );
    assert!(
        sink.registered.borrow().is_empty(),
        "leak: a connection was registered"
    );
}

#[test]
fn each_tenant_leases_only_its_own_connection() {
    let pools = budget();
    let sink = Recorder::default();
    let acme_ctx: TenantContext = active_context(ACME);
    let globex_ctx: TenantContext = active_context(GLOBEX);

    let acme_lease = route(Some(&acme_ctx), &pools, &sink).expect("acme leases");
    assert_eq!(
        acme_lease.connection_name(),
        "tenant:acme",
        "positive: own connection"
    );
    assert_eq!(acme_lease.tenant().as_str(), ACME);

    let globex_lease = route(Some(&globex_ctx), &pools, &sink).expect("globex leases");
    assert_eq!(
        globex_lease.connection_name(),
        "tenant:globex",
        "positive: own connection"
    );

    let registered = sink.registered.borrow();
    assert!(
        registered
            .iter()
            .all(|(name, id)| name.ends_with(id.as_str())),
        "every registration names its own tenant: {registered:?}"
    );
    assert!(
        !registered
            .iter()
            .any(|(name, id)| id == ACME && name.contains(GLOBEX)),
        "leak: acme's registration points at globex"
    );
}

#[test]
fn connection_name_is_derived_from_the_scope_and_is_distinct_per_tenant() {
    let acme = scope_of(&active_context(ACME));
    let globex = scope_of(&active_context(GLOBEX));
    let a = tenant_connection_name(&acme);
    let g = tenant_connection_name(&globex);
    assert_eq!(a, "tenant:acme");
    assert_ne!(a, g, "leak: two tenants share a connection name");
}

#[test]
fn same_tenant_shares_one_registered_pool() {
    // Two leases for the same tenant share one pool; the lease records its owner.
    let pools = budget();
    let sink = Recorder::default();
    let acme_ctx = active_context(ACME);
    let first = route(Some(&acme_ctx), &pools, &sink).expect("first lease");
    let second = route(Some(&acme_ctx), &pools, &sink).expect("second lease");
    assert_eq!(first.tenant(), second.tenant());
    drop(first);
    drop(second);
    assert_eq!(
        sink.registered.borrow().len(),
        1,
        "one pool per tenant, not per request"
    );
}
