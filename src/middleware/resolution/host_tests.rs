//! The host the domain resolver gets. A request that names no usable host, or two different ones,
//! names no tenant, although `Request::host` answers something for both. Also the `Vary` header of a
//! strategy that reads a header of its own, and tenant domains behind the framework's `TrustHosts`.

use laravel::Application;
use laravel::testing::MakesHttpRequests;

use super::cache_tests::{HOST, active_acme};
use super::*;
use crate::resolver::{ResolveError, ResolverKind, build};

/// The host `request_parts` finds in a request for `uri` with these headers.
fn host_of(uri: &str, headers: &[(&str, &str)]) -> Option<String> {
    let mut http = laravel::axum::http::Request::builder().uri(uri);
    for (name, value) in headers {
        http = http.header(*name, *value);
    }
    let http = http
        .body(laravel::axum::body::Body::empty())
        .expect("valid request");
    request_parts(&Request::from_http(http), "X-Org").host
}

#[test]
fn a_request_without_a_usable_host_names_none() {
    assert_eq!(host_of("/", &[]), None);
    for bad in ["user@localhost", "acme.example.test:123456", ""] {
        assert_eq!(host_of("/", &[("host", bad)]), None, "{bad:?}");
    }
    // So the domain resolver refuses it, whoever owns `localhost`.
    let parts = RequestParts {
        host: host_of("/", &[]),
        ..RequestParts::default()
    };
    assert!(matches!(
        build(ResolverKind::Domain, "").resolve(&parts),
        Err(ResolveError::BadHost(_))
    ));
}

#[test]
fn a_named_host_is_passed_on_whichever_place_names_it() {
    assert_eq!(host_of("/", &[("host", HOST)]).as_deref(), Some(HOST));
    // HTTP/2 names the host in the URI's authority.
    let uri = format!("https://{HOST}/");
    assert_eq!(host_of(&uri, &[]).as_deref(), Some(HOST));
    for named in ["localhost", "localhost:8000"] {
        assert_eq!(
            host_of("/", &[("host", named)]).as_deref(),
            Some("localhost"),
            "{named}"
        );
    }
    assert_eq!(
        host_of("http://localhost/", &[]).as_deref(),
        Some("localhost")
    );
}

#[test]
fn two_different_host_headers_name_none() {
    let other = "globex.example.test";
    for name in ["host", "x-forwarded-host"] {
        let both = |second| host_of("/", &[("host", HOST), (name, HOST), (name, second)]);
        assert_eq!(both(other), None, "{name}");
        assert_eq!(both(HOST).as_deref(), Some(HOST), "{name}");
    }
}

async fn pong() -> &'static str {
    "pong"
}

fn origin_app() -> Application {
    Application::configure()
        .with_routing(|routing, _| {
            routing.routes(|route| {
                let (backend, loader) = active_acme();
                let middleware = InitializeTenancy::new(
                    build(ResolverKind::Origin, ""),
                    Arc::new(backend),
                    Arc::new(loader),
                    "X-Org",
                );
                route.get("/ping", pong).middleware(middleware);
            });
        })
        .create()
}

#[laravel::test(app = origin_app)]
async fn the_origin_strategy_varies_on_origin(app: Application) {
    let response = app.get("/ping").await;
    response.assert_status(404);
    response.assert_header("vary", "Host, X-Forwarded-Host, X-Org, Origin");
}

/// An application in production, where `TrustHosts` checks: a tenant route, and a central route
/// bound to the central host. `every_host` trusts any host; otherwise only the `APP_URL` host is.
fn production_app(every_host: bool) -> Application {
    Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_middleware(move |middleware, _| {
            if every_host {
                middleware.trust_hosts(["*"]);
            }
        })
        .with_routing(|routing, _| {
            routing.routes(|route| {
                let (backend, loader) = active_acme();
                let middleware = InitializeTenancy::new(
                    build(ResolverKind::Domain, ""),
                    Arc::new(backend),
                    Arc::new(loader),
                    "X-Org",
                );
                route.get("/ping", pong).middleware(middleware);
                route.domain("localhost").group(|route| {
                    route.get("/admin", pong);
                });
            });
        })
        .create()
}

/// The setup `docs/INSTALLATION.md` gives for tenants with their own domains.
#[laravel::test]
async fn a_tenants_own_domain_needs_every_host_trusted_and_an_unknown_one_is_still_refused() {
    let default = production_app(false);
    let refused = default.get("/ping").header("host", HOST).await;
    refused.assert_status(400);

    let app = production_app(true);
    let own = app.get("/ping").header("host", HOST).await;
    own.assert_ok().assert_see("pong");
    let unknown = app.get("/ping").header("host", "nobody.test").await;
    unknown.assert_status(404);
    // The central route answers on the central host only.
    app.get("/admin")
        .header("host", "localhost")
        .await
        .assert_ok();
    for host in [HOST, "nobody.test"] {
        let central = app.get("/admin").header("host", host).await;
        central.assert_status(404);
    }
}
