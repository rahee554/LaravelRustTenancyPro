//! Through a real application: the framework signs, the package's middleware checks.

use laravel::Application;
use laravel::http::Request;
use laravel::testing::MakesHttpRequests;
use laravel::time::ToSpan;

use super::*;
use crate::middleware::test_support::TenantFromHeader;
use crate::urls::ValidateTenantSignature;
use crate::urls::test_admin::FakeAdmin;

/// The framework's own test key.
const KEY: &str = "base64:2fl+Ktvkfl+Fuz4Qp/A75G2RTiWVA/ZoKZvp6fiiM10=";

fn urls() -> TenantUrls {
    TenantUrls::new(Arc::new(FakeAdmin::two_tenants()), DomainRules::default())
}

async fn show() -> &'static str {
    "invoice"
}

/// Signs `show` for the tenant in `x-sign-for`, in this request.
async fn sign(request: Request) -> String {
    let target = request.header("x-sign-for").unwrap_or_default().to_owned();
    let Ok(target) = TenantId::new(target) else {
        return "error: no target".to_owned();
    };
    let origin = match urls().of(&target).await {
        Ok(origin) => origin,
        Err(err) => return format!("error: {err}"),
    };
    let params = vec![("invoice".to_owned(), "42".to_owned())];
    origin
        .temporary_signed_route(show, 30.minutes(), params)
        .unwrap_or_else(|err| format!("error: {err}"))
}

async fn link() -> String {
    let id = TenantId::new("acme").expect("valid");
    let origin = urls().of(&id).await.expect("known");
    origin.route(show, ()).expect("route")
}

fn create() -> Application {
    Application::configure()
        .with_env("APP_KEY", KEY)
        .with_env("APP_URL", "http://central.test:8000")
        .with_middleware(|middleware, _| {
            middleware.trust_hosts(["*"]);
        })
        .with_routing(|routing, _| {
            routing.routes(|route| {
                route.middleware(TenantFromHeader).group(|route| {
                    route.get("/sign", sign);
                    route.get("/link", link);
                    route.middleware(ValidateTenantSignature).group(|route| {
                        route.get("/invoices", show);
                    });
                });
            });
        })
        .create()
}

async fn signed(app: &Application, host: &str, target: &str) -> String {
    app.get("/sign")
        .header("host", host)
        .header("x-sign-for", target)
        .await
        .text()
}

async fn status(app: &Application, url: &str, host: &str, tenant: &str, expected: u16) {
    let path = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = &path[path.find('/').unwrap_or(0)..];
    app.get(path)
        .header("host", host)
        .header("x-test-tenant", tenant)
        .await
        .assert_status(expected);
}

#[laravel::test]
async fn a_signed_link_of_one_tenant_is_refused_on_another() {
    let app = create();
    let url = signed(&app, "shop.acme.test", "acme").await;
    assert!(url.starts_with("http://shop.acme.test/invoices?"), "{url}");
    assert!(url.contains("_tenant=acme"), "{url}");
    status(&app, &url, "shop.acme.test", "acme", 200).await;
    // Same URL text on the other tenant's host, or resolved to the other tenant.
    status(&app, &url, "globex.test", "globex", 403).await;
    status(&app, &url, "shop.acme.test", "globex", 403).await;
    let moved = url.replace("_tenant=acme", "_tenant=globex");
    status(&app, &moved, "globex.test", "globex", 403).await;
    // No tenant resolved.
    let unscoped = &url[url.find("/invoices").expect("path")..];
    app.get(unscoped)
        .header("host", "shop.acme.test")
        .await
        .assert_status(404);
    app.travel(31.minutes());
    status(&app, &url, "shop.acme.test", "acme", 403).await;
}

#[laravel::test]
async fn a_link_is_never_signed_for_a_host_that_is_not_the_tenants() {
    let app = create();
    let refused = format!("error: {}", UrlError::NotSignable);
    for host in ["globex.test", "central.test", "evil.test"] {
        assert_eq!(signed(&app, host, "acme").await, refused, "{host}");
    }
}

#[laravel::test]
async fn a_named_tenants_link_uses_its_primary_domain_whatever_the_request_host() {
    let app = create();
    app.get("/link")
        .header("host", "evil.test:1234")
        .await
        .assert_see("http://shop.acme.test:8000/invoices");
}

#[laravel::test]
async fn paths_that_leave_the_host_are_refused_and_current_needs_a_tenant() {
    let app = create();
    app.scope(async || {
        let urls = urls();
        let id = TenantId::new("globex").expect("valid");
        let origin = urls.of(&id).await.expect("known");
        assert_eq!(
            origin.to("/a?b=1"),
            Ok("http://globex.test:8000/a?b=1".to_owned())
        );
        for bad in [
            "",
            "a",
            "//evil.test",
            "/\\evil.test",
            "https://evil.test",
            "/%2f%2fx",
        ] {
            assert_eq!(origin.to(bad), Err(UrlError::BadPath), "{bad}");
        }
        assert_eq!(urls.current(None).await.err(), Some(UrlError::NoTenant));
        let unknown = TenantId::new("nobody").expect("valid");
        assert_eq!(urls.of(&unknown).await.err(), Some(UrlError::UnknownTenant));
    })
    .await;
}
