//! The limits are one request an hour, so a second request is refused however slow the run is.

use laravel::Application;
use laravel::rate_limit::Limit;
use laravel::testing::MakesHttpRequests;

use super::*;
use crate::middleware::NOT_FOUND_BODY;
use crate::middleware::test_support::{TenantFromHeader, TestUser};

const TENANT: &str = "x-test-tenant";

async fn ok() -> &'static str {
    "ok"
}

fn create() -> Application {
    let once = Throttle::new(Limit::per_hour(1));
    let clients = TenantThrottle::new("clients", once.clone());
    let everyone = TenantThrottle::new("everyone", once.global());
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                for path in ["/one", "/two"] {
                    route
                        .get(path, ok)
                        .middleware(TenantFromHeader)
                        .middleware(clients.clone());
                }
                route
                    .get("/everyone", ok)
                    .middleware(TenantFromHeader)
                    .middleware(everyone);
            });
        })
        .create()
}

#[laravel::test(app = create)]
async fn a_guest_network_is_counted_separately_on_each_tenant(app: Application) {
    let first = app.get("/one").header(TENANT, "acme").await;
    first.assert_status(200);
    first.assert_header("x-ratelimit-limit", "1");
    first.assert_header("x-ratelimit-remaining", "0");

    // Same tenant, equal throttle on another route: one shared count, and the framework's 429.
    let second = app.get("/two").header(TENANT, "acme").await;
    second.assert_status(429);
    second.assert_header_present("retry-after");
    second.assert_header("x-ratelimit-limit", "1");

    let other = app.get("/one").header(TENANT, "globex").await;
    other.assert_status(200);
    let other = app.get("/one").header(TENANT, "globex").await;
    other.assert_status(429);
}

#[laravel::test(app = create)]
async fn the_same_user_id_is_counted_separately_on_each_tenant(app: Application) {
    let user = TestUser {
        id: 7,
        password: None,
    };
    for (tenant, status) in [("acme", 200), ("acme", 429), ("globex", 200)] {
        let response = app
            .get("/one")
            .header(TENANT, tenant)
            .acting_as(&user)
            .await;
        response.assert_status(status);
    }
    // The user's count is not the guest's.
    let guest = app.get("/one").header(TENANT, "acme").await;
    guest.assert_status(200);
}

#[laravel::test(app = create)]
async fn a_global_throttle_covers_one_tenant_only(app: Application) {
    for (tenant, last, status) in [("acme", 1_u8, 200), ("acme", 2, 429), ("globex", 2, 200)] {
        let response = app
            .get("/everyone")
            .header(TENANT, tenant)
            .with_ip([203, 0, 113, last])
            .await;
        response.assert_status(status);
    }
}

#[laravel::test(app = create)]
async fn a_request_without_a_tenant_is_the_uniform_404(app: Application) {
    // Twice: it is refused, not counted.
    for _ in 0..2 {
        let response = app.get("/one").await;
        response.assert_status(404);
        assert_eq!(response.text().as_bytes(), NOT_FOUND_BODY);
        response.assert_header_missing("x-ratelimit-limit");
    }
}
