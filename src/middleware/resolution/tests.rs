//! Tests for the tenant resolution step.

use std::collections::HashMap;
use std::net::SocketAddr;

use laravel::Application;
use laravel::axum::extract::ConnectInfo;
use laravel::testing::MakesHttpRequests;

use super::*;
use crate::backend::{BackendResult, BoxFuture};
use crate::fake_backend::FakeBackend;
use crate::queue::TenantLoader;
use crate::resolver::ResolveError;
use crate::resolver::{ResolverKind, build, build_trusted};
use crate::secret::Secret;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

/// Loads tenant records from a map, by id.
struct MapLoader(HashMap<String, Tenant>);

impl TenantLoader for MapLoader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, BackendResult<Option<Tenant>>> {
        Box::pin(async move { Ok(self.0.get(id.as_str()).cloned()) })
    }
}

fn tenant(id: &str, status: TenantStatus) -> Tenant {
    Tenant {
        id: TenantId::new(id).expect("valid id"),
        status,
        database: TenantDatabase {
            host: "db.internal".to_owned(),
            name: DatabaseName::new(format!("tenant_{id}")).expect("valid name"),
            username: "u".to_owned(),
            password: Secret::new("p"),
            engine: None,
        },
    }
}

fn loader(tenants: &[Tenant]) -> MapLoader {
    MapLoader(
        tenants
            .iter()
            .map(|t| (t.id.as_str().to_owned(), t.clone()))
            .collect(),
    )
}

fn parts(host: &str, path: &str) -> RequestParts {
    RequestParts {
        host: Some(host.to_owned()),
        path: path.to_owned(),
        headers: Vec::new(),
        peer: None,
        query: None,
    }
}

#[laravel::test]
async fn a_known_domain_resolves_to_its_tenant() {
    let backend = FakeBackend::default().tenant("acme", "acme.example.test", &[], &[]);
    let tenants = [tenant("acme", TenantStatus::Active)];
    let context = resolve_request(
        build(ResolverKind::Domain, "").as_ref(),
        &backend,
        &loader(&tenants),
        &parts("acme.example.test", "/"),
    )
    .await
    .expect("resolves");
    assert_eq!(context.tenant().id.as_str(), "acme");
}

#[laravel::test]
async fn an_unknown_domain_is_refused_as_unknown_never_central() {
    let backend = FakeBackend::default().tenant("acme", "acme.example.test", &[], &[]);
    let tenants = [tenant("acme", TenantStatus::Active)];
    let err = resolve_request(
        build(ResolverKind::Domain, "").as_ref(),
        &backend,
        &loader(&tenants),
        &parts("other.example.test", "/"),
    )
    .await
    .unwrap_err();
    assert_eq!(err, ResolveRequestError::Unknown);
}

#[laravel::test]
async fn a_domain_whose_tenant_cannot_be_loaded_is_unknown() {
    let backend = FakeBackend::default().tenant("ghost", "ghost.example.test", &[], &[]);
    let err = resolve_request(
        build(ResolverKind::Domain, "").as_ref(),
        &backend,
        &loader(&[]),
        &parts("ghost.example.test", "/"),
    )
    .await
    .unwrap_err();
    assert_eq!(err, ResolveRequestError::Unknown);
}

#[laravel::test]
async fn a_loader_that_returns_another_tenant_is_refused() {
    let backend = FakeBackend::default().tenant("acme", "acme.example.test", &[], &[]);
    // The loader answers a lookup for "acme" with globex's record.
    let wrong = MapLoader(
        [("acme".to_owned(), tenant("globex", TenantStatus::Active))]
            .into_iter()
            .collect(),
    );
    let err = resolve_request(
        build(ResolverKind::Domain, "").as_ref(),
        &backend,
        &wrong,
        &parts("acme.example.test", "/"),
    )
    .await
    .unwrap_err();
    assert_eq!(err, ResolveRequestError::Unknown);
}

#[laravel::test]
async fn a_suspended_tenant_is_refused_by_domain_and_by_id() {
    let backend = FakeBackend::default().tenant("acme", "acme.example.test", &[], &[]);
    let tenants = [tenant("acme", TenantStatus::Suspended)];
    let by_domain = resolve_request(
        build(ResolverKind::Domain, "").as_ref(),
        &backend,
        &loader(&tenants),
        &parts("acme.example.test", "/"),
    )
    .await
    .unwrap_err();
    assert_eq!(by_domain, ResolveRequestError::NotServable);
    let by_id = resolve_request(
        build(ResolverKind::Path, "").as_ref(),
        &backend,
        &loader(&tenants),
        &parts("app.example.test", "/acme/orders"),
    )
    .await
    .unwrap_err();
    assert_eq!(by_id, ResolveRequestError::NotServable);
}

#[laravel::test]
async fn a_path_segment_resolves_by_id_without_the_backend() {
    let backend = FakeBackend::default();
    let tenants = [tenant("acme", TenantStatus::Active)];
    let context = resolve_request(
        build(ResolverKind::Path, "").as_ref(),
        &backend,
        &loader(&tenants),
        &parts("app.example.test", "/acme/orders"),
    )
    .await
    .expect("resolves");
    assert_eq!(context.tenant().id.as_str(), "acme");
}

#[laravel::test]
async fn a_tenant_header_without_a_trusted_peer_is_refused() {
    let backend = FakeBackend::default();
    let tenants = [tenant("acme", TenantStatus::Active)];
    let mut request = parts("app.example.test", "/");
    request
        .headers
        .push(("x-tenant-id".to_owned(), "acme".to_owned()));
    let err = resolve_request(
        build_trusted(
            ResolverKind::Header,
            "X-Tenant-Id",
            &["10.0.0.1".parse().unwrap()],
        )
        .as_ref(),
        &backend,
        &loader(&tenants),
        &request,
    )
    .await
    .unwrap_err();
    assert_eq!(err, ResolveRequestError::Refused);
}

#[laravel::test]
async fn no_tenant_named_in_the_path_is_refused() {
    let backend = FakeBackend::default();
    let err = resolve_request(
        build(ResolverKind::Path, "").as_ref(),
        &backend,
        &loader(&[]),
        &parts("app.example.test", "/"),
    )
    .await
    .unwrap_err();
    assert_eq!(err, ResolveRequestError::Refused);
}

const PROXY: &str = "10.0.0.1";

fn trusted_header_resolver() -> Box<dyn TenantResolver> {
    build_trusted(
        ResolverKind::Header,
        "X-Tenant-Id",
        &[PROXY.parse().expect("valid address")],
    )
}

fn from_proxy(headers: Vec<(String, String)>) -> RequestParts {
    RequestParts {
        peer: Some(PROXY.parse().expect("valid address")),
        query: None,
        headers,
        ..parts("app.example.test", "/")
    }
}

#[test]
fn a_non_utf8_tenant_header_is_refused_not_dropped() {
    let raw: [(&str, &[u8]); 1] = [("x-tenant-id", b"ac\xffme")];
    let headers = tenant_header_values(raw.into_iter(), "X-Tenant-Id");
    assert_eq!(headers.len(), 1, "the header is kept, not dropped");
    let result = trusted_header_resolver().resolve(&from_proxy(headers));
    assert!(
        matches!(result, Err(ResolveError::BadHeader(_))),
        "{result:?}"
    );
}

#[test]
fn a_non_utf8_duplicate_cannot_hide_behind_a_valid_first_value() {
    let raw: [(&str, &[u8]); 2] = [("x-tenant-id", b"acme"), ("X-Tenant-Id", b"\xff")];
    let headers = tenant_header_values(raw.into_iter(), "X-Tenant-Id");
    let result = trusted_header_resolver().resolve(&from_proxy(headers));
    assert_eq!(result, Err(ResolveError::AmbiguousHeader));
}

#[test]
fn only_the_configured_header_is_collected_and_every_duplicate_is_kept() {
    let raw: [(&str, &[u8]); 4] = [
        ("cookie", b"a=1"),
        ("x-tenant-id", b"acme"),
        ("x-other", b"\xff"),
        ("X-Tenant-Id", b"globex"),
    ];
    let headers = tenant_header_values(raw.into_iter(), "x-tenant-id");
    assert_eq!(
        headers,
        vec![
            ("x-tenant-id".to_owned(), "acme".to_owned()),
            ("X-Tenant-Id".to_owned(), "globex".to_owned()),
        ]
    );
}

#[test]
fn tenant_headers_are_added_and_a_handler_cache_control_is_kept() {
    let plain = apply_tenant_headers(Response::new("x"), "X-Org");
    assert_eq!(plain.headers()["vary"], "Host, X-Forwarded-Host, X-Org");
    assert_eq!(plain.headers()["cache-control"], "private, no-cache");

    let handler = Response::new("x")
        .with_header("vary", "Accept")
        .with_header("cache-control", "no-store");
    let merged = apply_tenant_headers(handler, "X-Org");
    assert_eq!(
        merged.headers()["vary"],
        "Accept, Host, X-Forwarded-Host, X-Org"
    );
    assert_eq!(merged.headers()["cache-control"], "no-store");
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
                    Arc::new(loader(&[tenant("acme", TenantStatus::Active)])),
                    "X-Org",
                );
                route.get("/acme/ping", pong).middleware(middleware);
                route.get("/central/ping", pong);
            });
        })
        .create()
}

#[laravel::test(app = create)]
async fn a_tenant_response_carries_the_cache_headers_and_a_central_one_does_not(app: Application) {
    let tenant = app.get("/acme/ping").await;
    tenant.assert_status(200);
    tenant.assert_header("vary", "Host, X-Forwarded-Host, X-Org");
    tenant.assert_header("cache-control", "private, no-cache");

    let central = app.get("/central/ping").await;
    central.assert_status(200);
    central.assert_header_missing("vary");
    central.assert_header_missing("cache-control");
}

fn request_from(peer: Option<&str>) -> Request {
    let mut http = laravel::axum::http::Request::new(laravel::axum::body::Body::empty());
    if let Some(peer) = peer {
        http.extensions_mut().insert(ConnectInfo(SocketAddr::new(
            peer.parse().expect("ip"),
            4000,
        )));
    }
    Request::from_http(http)
}

#[test]
fn the_peer_is_the_direct_connection_in_canonical_form() {
    assert_eq!(request_parts(&request_from(None), "X-Org").peer, None);
    let v4 = request_parts(&request_from(Some("10.0.0.1")), "X-Org");
    assert_eq!(v4.peer, Some("10.0.0.1".parse().unwrap()));
    let mapped = request_parts(&request_from(Some("::ffff:10.0.0.1")), "X-Org");
    assert_eq!(mapped.peer, Some("10.0.0.1".parse().unwrap()));
}

#[test]
fn a_mapped_peer_matches_a_trusted_proxy_given_in_either_form() {
    for configured in ["10.0.0.1", "::ffff:10.0.0.1"] {
        let resolver = build_trusted(
            ResolverKind::Header,
            "X-Tenant-Id",
            &[configured.parse().unwrap()],
        );
        let mut parts = request_parts(&request_from(Some("::ffff:10.0.0.1")), "X-Tenant-Id");
        parts
            .headers
            .push(("X-Tenant-Id".to_owned(), "acme".to_owned()));
        assert!(
            matches!(resolver.resolve(&parts), Ok(Some(_))),
            "{configured}"
        );
        let stranger = request_parts(&request_from(Some("10.0.0.2")), "X-Tenant-Id");
        let mut stranger = stranger;
        stranger
            .headers
            .push(("X-Tenant-Id".to_owned(), "acme".to_owned()));
        assert!(resolver.resolve(&stranger).is_err());
    }
}
