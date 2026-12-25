//! The page's address with every way to name a tenant.

use laravel::testing::{MakesHttpRequests, TestResponse};
use laravel_rust_tenancy_pro::resolver::ResolverKind;

use super::world::{PEER_HEADER, PROXY, Step, World, leads_to, tenant, world};

#[laravel::test]
async fn with_the_tenant_in_the_path_the_page_stays_below_it() {
    let world = world(Step::Package(ResolverKind::Path)).await;
    // The tenants share the central host here, which has pages of its own.
    let host = "admin.test";
    leads_to(
        &world.get(&format!("{host}/acme/maintenance")).await,
        302,
        "/acme",
        "off",
    );
    world.start(tenant("acme")).await;
    for path in ["/acme", "/acme/", "/acme/orders", "/acme/nowhere"] {
        let response = world.get(&format!("{host}{path}")).await;
        leads_to(&response, 302, "/acme/maintenance", path);
    }
    let page = world.get(&format!("{host}/acme/maintenance")).await;
    page.assert_status(503);
    assert!(page.text().contains("data-home=\"/acme\""));
    assert_eq!(world.hits(), 0);
    assert_eq!(
        world.get(&format!("{host}/admin")).await.text(),
        "a handler"
    );
    for path in ["/bolt/nowhere", "/maintenance", "/tenancy-pro/maintenance"] {
        let response = world.get(&format!("{host}{path}")).await;
        assert_eq!(response.status().as_u16(), 404, "{path}");
    }
}

/// From the trusted proxy.
async fn from_proxy(world: &World, url: &str, header: Option<&str>) -> TestResponse {
    let request = world.app.get(url).header("accept", "text/html");
    let request = request.header(PEER_HEADER, PROXY);
    let request = match header {
        Some(id) => request.header("x-tenant", id),
        None => request,
    };
    request.await
}

#[laravel::test]
async fn with_the_tenant_in_the_query_the_page_keeps_it() {
    let world = world(Step::Package(ResolverKind::Query)).await;
    world.start(tenant("acme")).await;
    let page = "https://any.test/maintenance?tenant=acme";
    let at = |path: &str| format!("https://any.test{path}?x=1&tenant=acme");
    for path in ["/", "/orders", "/nowhere"] {
        let response = from_proxy(&world, &at(path), None).await;
        leads_to(&response, 302, "/maintenance?tenant=acme", path);
    }
    from_proxy(&world, page, None).await.assert_status(503);
    world.end(tenant("acme")).await;
    leads_to(
        &from_proxy(&world, page, None).await,
        302,
        "/?tenant=acme",
        "over",
    );
}

#[laravel::test]
async fn with_the_tenant_in_a_header_the_page_is_at_the_root() {
    let world = world(Step::Package(ResolverKind::Header)).await;
    world.start(tenant("acme")).await;
    let url = "https://any.test/orders";
    let response = from_proxy(&world, url, Some("acme")).await;
    leads_to(&response, 302, "/maintenance", "acme");
    // The header of anybody else names nobody.
    let forged = world.app.get(url).header("x-tenant", "acme").await;
    assert_eq!(forged.status().as_u16(), 404);
    let central = from_proxy(&world, "https://admin.test/admin", Some("acme")).await;
    assert_eq!(central.text(), "a handler");
}

/// The provider cannot look into middleware of the application's own, and goes by the domain.
#[laravel::test]
async fn a_resolver_step_of_the_applications_own_changes_nothing() {
    let world = world(Step::Wrapped).await;
    world.start(tenant("acme")).await;
    for path in ["/", "/orders", "/nowhere"] {
        let response = world.get(&format!("acme.test{path}")).await;
        leads_to(&response, 302, "/maintenance", path);
    }
    let page = world.get("acme.test/maintenance").await;
    page.assert_status(503);
    assert_eq!(world.hits(), 0);
    assert_eq!(world.get("bolt.test/").await.status().as_u16(), 200);
}
