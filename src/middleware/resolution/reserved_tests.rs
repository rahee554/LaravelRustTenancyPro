//! Reserved names and the subdomain strategy through the resolution step: a tenant row does not
//! make a reserved name a tenant, and every refusal is a 404, never the central database.

use std::sync::Arc;

use laravel::Application;
use laravel::testing::MakesHttpRequests;

use super::*;
use crate::backend::{BackendResult, BoxFuture};
use crate::fake_backend::FakeBackend;
use crate::resolver::{ResolverKind, ResolverOptions, build, build_with};
use crate::secret::Secret;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

/// Has an active tenant record for every id it is asked for, so only the resolver can refuse.
struct EveryTenant;

impl TenantLoader for EveryTenant {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, BackendResult<Option<Tenant>>> {
        Box::pin(async move {
            Ok(Some(Tenant {
                id: id.clone(),
                status: TenantStatus::Active,
                database: TenantDatabase {
                    host: "db.internal".to_owned(),
                    name: DatabaseName::new("tenant_db").expect("valid name"),
                    username: "u".to_owned(),
                    password: Secret::new("p"),
                    engine: None,
                },
            }))
        })
    }
}

fn subdomain() -> Box<dyn TenantResolver> {
    let options = ResolverOptions::from_lists("example.test", "", false).expect("valid lists");
    build_with(ResolverKind::Subdomain, "", &[], &options)
}

async fn resolve(
    resolver: &dyn TenantResolver,
    host: &str,
    path: &str,
) -> Result<String, ResolveRequestError> {
    let parts = RequestParts {
        host: Some(host.to_owned()),
        path: path.to_owned(),
        ..RequestParts::default()
    };
    resolve_request(resolver, &FakeBackend::default(), &EveryTenant, &parts)
        .await
        .map(|context| context.tenant().id.as_str().to_owned())
}

#[laravel::test]
async fn a_reserved_name_is_refused_even_when_a_tenant_has_that_id() {
    let path = build(ResolverKind::Path, "");
    for name in ["www", "api", "admin"] {
        assert_eq!(
            resolve(path.as_ref(), "example.test", &format!("/{name}/x")).await,
            Err(ResolveRequestError::Refused),
            "path {name}"
        );
        assert_eq!(
            resolve(subdomain().as_ref(), &format!("{name}.example.test"), "/").await,
            Err(ResolveRequestError::Refused),
            "subdomain {name}"
        );
    }
    // Positive controls: the same loader does serve other names.
    assert_eq!(
        resolve(path.as_ref(), "example.test", "/acme/x").await,
        Ok("acme".to_owned())
    );
    assert_eq!(
        resolve(subdomain().as_ref(), "acme.example.test", "/").await,
        Ok("acme".to_owned())
    );
}

async fn pong() -> &'static str {
    "pong"
}

fn path_app() -> Application {
    Application::configure()
        .with_routing(|routing, _| {
            routing.routes(|route| {
                let middleware = InitializeTenancy::new(
                    build(ResolverKind::Path, ""),
                    Arc::new(FakeBackend::default()),
                    Arc::new(EveryTenant),
                    "X-Tenant-Id",
                );
                route.get("/{tenant}/{item}", pong).middleware(middleware);
            });
        })
        .create()
}

#[laravel::test(app = path_app)]
async fn a_doubled_leading_slash_reaches_no_tenant(app: Application) {
    app.get("/acme/7").await.assert_status(200);
    app.get("//acme/7").await.assert_status(404);
}

fn create() -> Application {
    Application::configure()
        // Every host reaches the resolver, which is what this test is about.
        .with_middleware(|middleware, _| {
            middleware.trust_hosts(["*"]);
        })
        .with_routing(|routing, _| {
            routing.routes(|route| {
                let middleware = InitializeTenancy::new(
                    subdomain(),
                    Arc::new(FakeBackend::default()),
                    Arc::new(EveryTenant),
                    "X-Tenant-Id",
                );
                route.get("/ping", pong).middleware(middleware);
            });
        })
        .create()
}

#[laravel::test(app = create)]
async fn the_middleware_answers_404_for_anything_but_a_tenant_subdomain(app: Application) {
    let served = app.get("/ping").header("host", "acme.example.test").await;
    served.assert_status(200);
    for host in [
        "example.test",
        "api.example.test",
        "a.b.example.test",
        "evil-example.test",
        "example.test.evil.test",
    ] {
        let refused = app.get("/ping").header("host", host).await;
        refused.assert_status(404);
    }
}
