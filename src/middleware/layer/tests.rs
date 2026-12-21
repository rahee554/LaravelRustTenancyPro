use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use laravel::Application;
use laravel::testing::MakesHttpRequests;
use laravel::time::{ExactDuration, ToSpan};

use super::*;
use crate::pool::tests::tenant;
use crate::tenant::{TenantId, TenantStatus};

/// Test-only stand-in for the resolver: puts the tenant named in `x-test-tenant` into
/// the request extensions. `x-test-status: suspended` makes that tenant suspended.
struct FakeResolver;

impl Middleware for FakeResolver {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        if let Some(id) = request.header("x-test-tenant").map(str::to_owned) {
            let mut tenant = tenant(&id);
            if let Some(host) = request.header("x-test-host") {
                tenant.database.host = host.to_owned();
            }
            if request.header("x-test-status") == Some("suspended") {
                tenant.status = TenantStatus::Suspended;
            }
            request
                .extensions_mut()
                .insert(TenantContext::new(Arc::new(tenant)));
        }
        Ok(next.run(request).await)
    }
}

fn settings() -> ConnectionSettings {
    ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    }
}

static POOLS: LazyLock<PoolBudget> =
    LazyLock::new(|| PoolBudget::new(PoolLimits::new(3, 300, 100).unwrap()));
/// A budget of one pool, to show the exhausted answer over HTTP.
static TINY: LazyLock<PoolBudget> =
    LazyLock::new(|| PoolBudget::new(PoolLimits::new(1, 1, 1).unwrap()));
static HANDLER_CALLS: AtomicUsize = AtomicUsize::new(0);
/// Requests currently inside `rendezvous`, and the most that were ever inside at once.
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
static PEAK_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
static TINY_ENTERED: AtomicBool = AtomicBool::new(false);
static TINY_RELEASE: AtomicBool = AtomicBool::new(false);
static HANG_ENTERED: AtomicBool = AtomicBool::new(false);

/// Answers with the default connection name the handler sees and the leases held on it.
async fn probe() -> String {
    HANDLER_CALLS.fetch_add(1, Ordering::SeqCst);
    let name = db::manager().default_connection_name();
    let leases = name
        .strip_prefix("tenant:")
        .map_or(0, |id| POOLS.leases(&TenantId::new(id).unwrap()));
    format!("{name} {leases}")
}

/// Waits until `condition` holds. Ordering in these tests comes from signals the handlers set;
/// this only polls for them, with a bound that a healthy run never reaches (a timeout panics).
async fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        laravel::task::sleep(1.milliseconds()).await;
    }
}

/// Like `probe`, but leaves only once a second request is inside a `rendezvous` handler too, so
/// two requests are proven to run at the same time. `PEAK_IN_FLIGHT` never goes down, so the
/// first to leave cannot strand the other.
async fn rendezvous() -> String {
    let now = IN_FLIGHT.fetch_add(1, Ordering::SeqCst) + 1;
    PEAK_IN_FLIGHT.fetch_max(now, Ordering::SeqCst);
    wait_until("a second request in the handler", || {
        PEAK_IN_FLIGHT.load(Ordering::SeqCst) >= 2
    })
    .await;
    let body = probe().await;
    IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    body
}

/// Signals that it is inside the handler, then keeps its lease until the test lets go.
async fn tiny_hold() -> String {
    TINY_ENTERED.store(true, Ordering::SeqCst);
    wait_until("the test to release the tiny handler", || {
        TINY_RELEASE.load(Ordering::SeqCst)
    })
    .await;
    probe().await
}

/// Signals that it is inside the handler, then never finishes: the test drops the request
/// future while it waits here.
async fn hang() -> String {
    HANG_ENTERED.store(true, Ordering::SeqCst);
    laravel::task::sleep(60.seconds()).await;
    String::new()
}

fn create() -> Application {
    let middleware = TenantConnection::new(POOLS.clone(), settings());
    let tiny = TenantConnection::new(TINY.clone(), settings());
    Application::configure()
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                route
                    .get("/probe", probe)
                    .middleware(FakeResolver)
                    .middleware(middleware.clone());
                route
                    .get("/hang", hang)
                    .middleware(FakeResolver)
                    .middleware(middleware.clone());
                route
                    .get("/slow", rendezvous)
                    .middleware(FakeResolver)
                    .middleware(middleware.clone());
                route
                    .get("/tiny-slow", tiny_hold)
                    .middleware(FakeResolver)
                    .middleware(tiny.clone());
                route
                    .get("/tiny", probe)
                    .middleware(FakeResolver)
                    .middleware(tiny);
                route.get("/no-resolver", probe).middleware(middleware);
            });
        })
        .create()
}

// Holding the std lock across awaits is the point: it keeps the whole test serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn request_runs_on_its_tenant_connection_and_missing_context_fails(app: Application) {
    let _serial = crate::middleware::test_support::serial();
    let central = db::manager().default_connection_name();
    assert!(!central.starts_with("tenant:"));

    // Two tenants, one after the other: each handler sees only its own connection, with
    // its lease held while it runs.
    for id in ["acme", "globex"] {
        let response = app.get("/probe").header("x-test-tenant", id).await;
        response.assert_status(200);
        assert_eq!(response.text(), format!("tenant:{id} 1"));
        assert_eq!(
            POOLS.leases(&TenantId::new(id).unwrap()),
            0,
            "lease released"
        );
        assert!(
            db::manager()
                .connection_names()
                .contains(&format!("tenant:{id}"))
        );
    }
    // The application default is unchanged outside the request.
    assert_eq!(db::manager().default_connection_name(), central);

    // Missing tenant context (strict): refused before the handler runs, so the handler
    // never sees the central connection.
    let calls = HANDLER_CALLS.load(Ordering::SeqCst);
    let mut names_before = db::manager().connection_names();
    names_before.sort();
    let open_before = POOLS.stats().open_pools;
    for uri in ["/probe", "/no-resolver"] {
        app.get(uri).await.assert_status(404);
    }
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
    assert_eq!(db::manager().default_connection_name(), central);

    // A malformed host is refused with a fixed message before any pool is registered. The
    // message is in the body only for a JSON answer (outside debug mode an HTML 500 shows the
    // reason phrase), so the request asks for JSON.
    let response = app
        .get("/probe")
        .header("x-test-tenant", "badhost")
        .header("x-test-host", "db.secret:abc")
        .header("accept", "application/json")
        .await;
    response.assert_status(500);
    assert_eq!(
        response.text(),
        r#"{"message":"tenant database settings are invalid"}"#
    );
    assert!(!response.text().contains("secret"));
    assert!(!POOLS.is_open(&TenantId::new("badhost").unwrap()));
    assert_eq!(
        HANDLER_CALLS.load(Ordering::SeqCst),
        calls,
        "handler not run for the bad host"
    );
    assert_eq!(db::manager().default_connection_name(), central);

    // A request future dropped mid-flight (client gone, timeout) releases its lease.
    let hanging = TenantId::new("hang").unwrap();
    let request = app.get("/hang").header("x-test-tenant", "hang");
    laravel::task::select! {
        _ = request => panic!("the hanging request finished"),
        () = wait_until("the hang handler to start", || HANG_ENTERED.load(Ordering::SeqCst)) => {}
    }
    // The request future was dropped inside the handler.
    assert_eq!(
        POOLS.leases(&hanging),
        0,
        "dropped future released the lease"
    );
    assert!(
        POOLS.is_open(&hanging),
        "the pool was registered and is now idle"
    );
    assert_eq!(POOLS.stats().leases, 0);
    assert_eq!(db::manager().default_connection_name(), central);

    // Two tenants at the same time, on one task (`laravel::task::join!` is `tokio::join!`,
    // `laravel-rust-core-0.3.0/src/task.rs:23`): each request sees only its own connection and
    // holds exactly one lease while the other is in flight.
    // The in-flight counters start from zero, so the peak below is this block's alone.
    IN_FLIGHT.store(0, Ordering::SeqCst);
    PEAK_IN_FLIGHT.store(0, Ordering::SeqCst);
    let (acme, globex) = laravel::task::join!(
        app.get("/slow").header("x-test-tenant", "acme"),
        app.get("/slow").header("x-test-tenant", "globex"),
    );
    acme.assert_status(200);
    globex.assert_status(200);
    assert_eq!(
        PEAK_IN_FLIGHT.load(Ordering::SeqCst),
        2,
        "both requests were inside their handlers at the same time"
    );
    assert_eq!(acme.text(), "tenant:acme 1");
    assert_eq!(globex.text(), "tenant:globex 1");
    assert_eq!(POOLS.stats().leases, 0, "both leases released");
    assert_eq!(db::manager().default_connection_name(), central);

    // A budget of one pool: while `one` is in the handler, `two` is refused with 503. The
    // handler signals when it is in and holds its lease until `two` has been answered.
    let (held, refused) = laravel::task::join!(
        app.get("/tiny-slow").header("x-test-tenant", "one"),
        async {
            wait_until("tenant one in the handler", || {
                TINY_ENTERED.load(Ordering::SeqCst)
            })
            .await;
            let refused = app
                .get("/tiny")
                .header("x-test-tenant", "two")
                .header("accept", "application/json")
                .await;
            TINY_RELEASE.store(true, Ordering::SeqCst);
            refused
        },
    );
    held.assert_status(200);
    refused.assert_status(503);
    // The body is fixed text: no pool counts or other numbers reach the client.
    assert_eq!(
        refused.text(),
        r#"{"message":"tenant connections are busy; retry later"}"#
    );
    assert!(!refused.text().chars().any(|c| c.is_ascii_digit()));
    assert_eq!(TINY.stats().leases, 0);
    assert!(!TINY.is_open(&TenantId::new("two").unwrap()));
    assert_eq!(db::manager().default_connection_name(), central);
}

mod busy;
mod dispatch;
mod suspended;
