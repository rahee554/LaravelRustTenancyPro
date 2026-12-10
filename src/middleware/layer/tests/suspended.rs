//! The suspended-tenant case, over HTTP, on the fixtures of the parent module.

use super::*;

// Same serial-lock pattern as the test above: the std lock is held across awaits on purpose.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn suspended_tenant_is_refused_before_the_handler_or_any_pool(app: Application) {
    let _serial = crate::middleware::test_support::serial();
    let central = db::manager().default_connection_name();
    let calls = HANDLER_CALLS.load(Ordering::SeqCst);
    let mut names_before = db::manager().connection_names();
    names_before.sort();
    let open_before = POOLS.stats().open_pools;

    // A suspended tenant is not servable: the middleware answers 404 without registering a
    // connection, leasing a pool, or running the handler.
    app.get("/probe")
        .header("x-test-tenant", "frozen")
        .header("x-test-status", "suspended")
        .await
        .assert_status(404);
    assert_eq!(
        HANDLER_CALLS.load(Ordering::SeqCst),
        calls,
        "handler not run"
    );
    let mut names_after = db::manager().connection_names();
    names_after.sort();
    assert_eq!(
        names_after, names_before,
        "no connection registered or removed"
    );
    assert_eq!(POOLS.stats().open_pools, open_before, "no pool opened");
    assert!(!POOLS.is_open(&TenantId::new("frozen").unwrap()));
    assert_eq!(POOLS.stats().leases, 0);
    assert_eq!(db::manager().default_connection_name(), central);
}
