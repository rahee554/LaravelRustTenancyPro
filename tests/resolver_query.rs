//! RESOLVER-QUERY-001: the `query` strategy end to end. A real `laravel::Application` with
//! `InitializeTenancy` built from the strategy name. The query strategy is off unless it is named;
//! a missing, unknown, invalid or untrusted-peer value gets the IDENTICAL uniform 404; a known
//! tenant from a trusted proxy reaches the tenant. Requires the `laravel` feature.
#![cfg(feature = "laravel")]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use laravel::Application;
use laravel::axum::extract::ConnectInfo;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::testing::{MakesHttpRequests, TestResponse};
use laravel_rust_tenancy_pro::backend::{BackendResult, BoxFuture};
use laravel_rust_tenancy_pro::middleware::{
    InitializeTenancy, NOT_FOUND_BODY, NOT_FOUND_CONTENT_TYPE, TenantContext,
};
use laravel_rust_tenancy_pro::plan::Target;
use laravel_rust_tenancy_pro::queue::TenantLoader;
use laravel_rust_tenancy_pro::{
    BackendError, DatabaseName, Domain, ResolverKind, Secret, TenancyBackend, Tenant,
    TenantDatabase, TenantId, TenantStatus, build_trusted,
};

const PROXY: &str = "10.0.0.1";
const OUTSIDER: &str = "203.0.113.9";
/// Names the simulated direct peer, since a test request has no socket.
const PEER_HEADER: &str = "x-test-peer";
const REQUEST_ID: &str = "query-probe";

/// Domain lookups only; request resolution never calls the migration methods.
struct Domains(HashMap<String, String>);

impl TenancyBackend for Domains {
    fn tenant_for_domain<'a>(
        &'a self,
        domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async move { Ok(self.0.get(domain.as_str()).cloned()) })
    }
    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(self.0.values().cloned().collect()) })
    }
    fn expected_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
    fn recorded_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
    fn pending_seeders<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
    fn apply_migrations<'a>(
        &'a self,
        _: &'a Target,
        _: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
}

struct Registry(HashMap<String, Tenant>);

impl TenantLoader for Registry {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move { Ok(self.0.get(id.as_str()).cloned()) })
    }
}

fn tenant(id: &str) -> Tenant {
    Tenant {
        id: TenantId::new(id).unwrap(),
        status: TenantStatus::Active,
        database: TenantDatabase {
            host: "127.0.0.1".into(),
            name: DatabaseName::new(format!("tenant_{id}")).unwrap(),
            username: "app".into(),
            password: Secret::new("query-test-password"),
            engine: None,
        },
    }
}

/// Records the simulated peer as the `ConnectInfo` a real server would set, then runs tenancy.
struct WithPeer(InitializeTenancy);

impl Middleware for WithPeer {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let peer = request
            .headers()
            .get(PEER_HEADER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        if let Some(ip) = peer {
            request
                .extensions_mut()
                .insert(ConnectInfo(SocketAddr::new(ip, 4000)));
        }
        self.0.handle(request, next).await
    }
}

async fn whoami(request: Request) -> String {
    let context = request.extension::<TenantContext>().expect("tenant set");
    format!("tenant={}", context.tenant().id.as_str())
}

fn create_for(name: &str) -> Application {
    let backend = Domains(
        [("acme.example.com".to_owned(), "acme".to_owned())]
            .into_iter()
            .collect(),
    );
    let registry = Registry([("acme".to_owned(), tenant("acme"))].into_iter().collect());
    // The strategy is picked by its configuration name, as the application config does.
    let kind: ResolverKind = name.parse().expect("a strategy name");
    let resolver = build_trusted(kind, "X-Tenant-Id", &[PROXY.parse().unwrap()]);
    let middleware = WithPeer(InitializeTenancy::new(
        resolver,
        Arc::new(backend),
        Arc::new(registry),
        "X-Tenant-Id",
    ));
    Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_middleware(|middleware, _| {
            middleware.trust_hosts(["*.example.com"]);
        })
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                route.get("/", whoami).middleware(middleware);
            });
        })
        .create()
}

/// The default strategy (domain), with no query strategy named.
fn create_default() -> Application {
    create_for("domain")
}

/// The query strategy, enabled by naming it.
fn create() -> Application {
    create_for("query")
}

/// A request from `peer` to `uri`. The host is always the unknown one.
async fn send(app: &Application, peer: &str, uri: &str) -> TestResponse {
    app.get(uri)
        .header("host", "nobody.example.com")
        .header("x-request-id", REQUEST_ID)
        .header(PEER_HEADER, peer)
        .await
}

fn snapshot(response: &TestResponse) -> (u16, Vec<(String, String)>, String) {
    let mut headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(n, v)| {
            (
                n.as_str().to_owned(),
                v.to_str().unwrap_or("<bin>").to_owned(),
            )
        })
        .collect();
    headers.sort();
    (response.status().as_u16(), headers, response.text())
}

#[test]
fn the_query_strategy_is_off_unless_named() {
    assert_eq!("query".parse::<ResolverKind>(), Ok(ResolverKind::Query));
    assert_eq!("domain".parse::<ResolverKind>(), Ok(ResolverKind::Domain));
}

#[laravel::test(app = create_default)]
async fn the_default_strategy_ignores_the_query_value(app: Application) {
    let reference = snapshot(&send(&app, PROXY, "/").await);
    let with_query = send(&app, PROXY, "/?tenant=acme").await;
    assert_eq!(snapshot(&with_query), reference);
    assert_eq!(reference.0, 404);
}

#[laravel::test(app = create)]
async fn naming_the_query_strategy_turns_it_on(app: Application) {
    let response = send(&app, PROXY, "/?tenant=acme").await;
    response.assert_status(200);
    assert_eq!(response.text(), "tenant=acme");
}

#[laravel::test(app = create)]
async fn a_missing_unknown_or_invalid_query_value_is_the_uniform_404(app: Application) {
    let missing = snapshot(&send(&app, PROXY, "/").await);
    let (status, headers, body) = missing.clone();
    assert_eq!(status, 404);
    assert_eq!(body.as_bytes(), NOT_FOUND_BODY);
    assert!(
        headers
            .iter()
            .any(|(n, v)| n == "content-type" && v == NOT_FOUND_CONTENT_TYPE)
    );
    for uri in [
        "/?tenant=nobody",
        "/?tenant=",
        "/?tenant=a%2Fb",
        "/?tenant=../etc",
        "/?tenant=acme&tenant=other",
        "/?tenant=%00",
    ] {
        assert_eq!(snapshot(&send(&app, PROXY, uri).await), missing, "{uri}");
    }
}

#[laravel::test(app = create)]
async fn the_query_value_from_an_untrusted_peer_gets_the_uniform_404(app: Application) {
    let reference = snapshot(&send(&app, PROXY, "/").await);
    let outsider = send(&app, OUTSIDER, "/?tenant=acme").await;
    assert_eq!(snapshot(&outsider), reference);
    // No peer information at all is untrusted too.
    let hand_built = app
        .get("/?tenant=acme")
        .header("host", "nobody.example.com")
        .header("x-request-id", REQUEST_ID)
        .await;
    assert_eq!(snapshot(&hand_built), reference);
}
