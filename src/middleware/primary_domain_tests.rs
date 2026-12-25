use laravel::Application;
use laravel::http::Method;
use laravel::testing::MakesHttpRequests;

use super::*;
use crate::middleware::test_support::TenantFromHeader;
use crate::urls::test_admin::FakeAdmin;

fn redirects() -> RedirectToPrimaryDomain {
    RedirectToPrimaryDomain::new(Arc::new(FakeAdmin::two_tenants()), DomainRules::default())
        .except("/.well-known/")
}

fn app(middleware: RedirectToPrimaryDomain) -> Application {
    Application::configure()
        .with_env("APP_URL", "http://central.test")
        .with_middleware(|middleware, _| {
            middleware.trust_hosts(["*"]);
        })
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                route.middleware(TenantFromHeader).group(|route| {
                    route.middleware(middleware.clone()).group(|route| {
                        route.get("/orders", || async { "served" });
                        route.post("/orders", || async { "served" });
                        route.get("/.well-known/check", || async { "served" });
                    });
                });
            });
        })
        .create()
}

async fn visit(
    app: &Application,
    method: Method,
    path: &str,
    host: &str,
    tenant: &str,
) -> (u16, Option<String>) {
    let response = app
        .request(method, path)
        .header("host", host)
        .header("x-test-tenant", tenant)
        .await;
    let location = response.header("location").map(str::to_owned);
    let expected: u16 = if location.is_some() { 302 } else { 200 };
    response.assert_status(expected);
    (expected, location)
}

#[laravel::test]
async fn a_secondary_domain_is_sent_to_the_primary_with_path_and_query() {
    let app = app(redirects());
    let target = "http://shop.acme.test/orders?page=2&next=%2F%2Fevil.test";
    for method in [Method::GET, Method::HEAD] {
        let path = "/orders?page=2&next=%2F%2Fevil.test";
        let got = visit(&app, method, path, "www.acme.test", "acme").await;
        assert_eq!(got, (302, Some(target.to_owned())));
    }
}

#[laravel::test]
async fn everything_else_is_served() {
    let app = app(redirects());
    let cases = [
        (Method::GET, "/orders", "shop.acme.test", "acme"),
        (Method::POST, "/orders", "www.acme.test", "acme"),
        (Method::GET, "/.well-known/check", "www.acme.test", "acme"),
        (Method::GET, "/orders", "unknown.test", "acme"),
        // Another tenant's domain is not one of acme's, and globex has no primary.
        (Method::GET, "/orders", "globex.test", "acme"),
        (Method::GET, "/orders", "globex.test", "globex"),
    ];
    for (method, path, host, tenant) in cases {
        let got = visit(&app, method.clone(), path, host, tenant).await;
        assert_eq!(got, (200, None), "{method} {path} {host} {tenant}");
    }
}

#[laravel::test]
async fn permanent_sends_301_and_no_tenant_is_404() {
    let app = app(redirects().permanent());
    app.get("/orders")
        .header("host", "www.acme.test")
        .header("x-test-tenant", "acme")
        .await
        .assert_status(301)
        .assert_header("location", "http://shop.acme.test/orders");
    app.get("/orders")
        .header("host", "www.acme.test")
        .await
        .assert_status(404);
}
