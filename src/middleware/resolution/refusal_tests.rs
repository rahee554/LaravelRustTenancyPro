//! How a failed resolution is answered: a failed lookup is a 503 that no cache keeps and that
//! names no tenant; unknown, not servable and refused stay the canonical 404.

use std::sync::Arc;

use laravel::Application;
use laravel::testing::MakesHttpRequests;

use super::*;
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::fake_backend::FakeBackend;
use crate::middleware::unavailable::{
    RETRY_AFTER_SECONDS, UNAVAILABLE_BODY, UNAVAILABLE_LOG, UNAVAILABLE_STATUS, refusal,
};
use crate::queue::TenantLoader;
use crate::resolver::{ResolverKind, build};
use crate::tenant::{Tenant, TenantId};

/// A central database that is down: every load fails, with text that must never reach a client.
struct DownLoader;

impl TenantLoader for DownLoader {
    fn load<'a>(&'a self, _id: &'a TenantId) -> BoxFuture<'a, BackendResult<Option<Tenant>>> {
        Box::pin(async {
            Err(BackendError::new(
                "password=hunter2 host=db.secret.internal",
            ))
        })
    }
}

async fn pong() -> &'static str {
    "pong"
}

fn create() -> Application {
    Application::configure()
        .with_routing(|routing, _| {
            routing.routes(|route| {
                let middleware = InitializeTenancy::new(
                    build(ResolverKind::Path, ""),
                    Arc::new(FakeBackend::default()),
                    Arc::new(DownLoader),
                    "X-Org",
                );
                route.get("/acme/ping", pong).middleware(middleware);
            });
        })
        .create()
}

#[test]
fn a_failed_lookup_maps_to_a_503_with_no_store_and_retry_after() {
    let http = refusal(ResolveRequestError::Lookup).into_http();
    assert_eq!(http.status(), UNAVAILABLE_STATUS);
    assert_eq!(http.status(), 503);
    assert_eq!(http.headers()["cache-control"], "no-store");
    assert_eq!(http.headers()["retry-after"], RETRY_AFTER_SECONDS);
    assert!(RETRY_AFTER_SECONDS.parse::<u32>().is_ok());
}

#[test]
fn unknown_not_servable_and_refused_stay_the_canonical_404() {
    for err in [
        ResolveRequestError::Unknown,
        ResolveRequestError::NotServable,
        ResolveRequestError::Refused,
    ] {
        let http = refusal(err).into_http();
        assert_eq!(http.status(), 404, "{err:?}");
        assert_eq!(http.headers()["cache-control"], "no-store", "{err:?}");
        assert!(!http.headers().contains_key("retry-after"), "{err:?}");
    }
}

#[test]
fn the_503_body_and_log_line_hold_no_tenant_data() {
    for text in [UNAVAILABLE_BODY, UNAVAILABLE_LOG] {
        for forbidden in ["acme", "example", "host", "password", "secret", "tenant:"] {
            assert!(!text.contains(forbidden), "{text:?} mentions {forbidden}");
        }
    }
}

#[laravel::test(app = create)]
async fn a_central_outage_through_the_middleware_is_a_503_that_leaks_nothing(app: Application) {
    let response = app.get("/acme/ping").await;
    response.assert_status(503);
    response.assert_header("cache-control", "no-store");
    response.assert_header("retry-after", RETRY_AFTER_SECONDS);
    response.assert_header("vary", "Host, X-Forwarded-Host, X-Org");
    let body = response.text();
    assert_eq!(body, UNAVAILABLE_BODY);
    for leaked in ["hunter2", "db.secret", "acme"] {
        assert!(!body.contains(leaked), "{leaked}");
    }
}
