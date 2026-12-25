//! Every kind of request to a tenant in maintenance, and who is not affected.

use laravel::http::Method;
use laravel::testing::{MakesHttpRequests, TestResponse};
use laravel_rust_tenancy_pro::MaintenanceScope;
use laravel_rust_tenancy_pro::resolver::ResolverKind;

use super::world::{Step, World, leads_to, tenant, world};

const DOMAIN: Step = Step::Package(ResolverKind::Domain);

/// No handler ran, and the tenant's database file was never made.
fn untouched(world: &World) {
    assert_eq!(world.hits(), 0, "a handler ran");
    let folder = world.scratch.0.join("tenants/acme/database");
    assert!(!folder.exists(), "the tenant's database was opened");
}

#[laravel::test]
async fn every_page_leads_to_the_maintenance_page() {
    let world = world(DOMAIN).await;
    world.start(tenant("acme")).await;
    for path in [
        "/",
        "/orders",
        "/orders?page=2",
        "/login",
        "/nowhere",
        "/api/orders",
        "/admin",
        "/webhooks/pay",
        "/site/assets/brand/logo.png",
        "/favicon.ico",
        "/files/report.pdf",
        "/maintenance/",
        "/maintenance/more",
        "/Maintenance",
    ] {
        let response = world.get(&format!("acme.test{path}")).await;
        leads_to(&response, 302, "/maintenance", path);
        assert_eq!(response.text(), "", "{path}");
    }
    let head = world.app.request(Method::HEAD, "https://acme.test/").await;
    leads_to(&head, 302, "/maintenance", "HEAD");
    untouched(&world);
}

#[laravel::test]
async fn a_form_and_every_other_method_ask_for_the_page_with_get() {
    let world = world(DOMAIN).await;
    world.start(tenant("acme")).await;
    let app = &world.app;
    for path in ["/", "/login", "/webhooks/pay", "/nowhere"] {
        let url = format!("https://acme.test{path}");
        let form = "application/x-www-form-urlencoded";
        let post = app.post(url.as_str()).header("content-type", form).await;
        leads_to(&post, 303, "/maintenance", path);
    }
    for (method, response) in [
        ("PUT", app.put("https://acme.test/api/orders").await),
        ("PATCH", app.patch("https://acme.test/orders").await),
        ("DELETE", app.delete("https://acme.test/orders").await),
    ] {
        leads_to(&response, 303, "/maintenance", method);
    }
    untouched(&world);
}

#[track_caller]
fn is_json(response: &TestResponse, what: &str) {
    assert_eq!(response.status().as_u16(), 503, "{what}");
    response.assert_header("content-type", "application/json");
    response.assert_header("retry-after", "120");
    response.assert_header("cache-control", "no-store");
    let body: serde_json::Value = serde_json::from_str(&response.text()).expect("JSON");
    assert_eq!(body["message"], super::world::MESSAGE, "{what}");
}

#[laravel::test]
async fn a_request_for_data_gets_503_and_the_message_as_json() {
    let world = world(DOMAIN).await;
    world.start(tenant("acme")).await;
    let app = &world.app;
    let json = "application/json";
    for path in ["/", "/api/orders", "/orders", "/nowhere", "/maintenance"] {
        let url = format!("https://acme.test{path}");
        is_json(&app.get(url.as_str()).header("accept", json).await, path);
    }
    let script = app
        .get("https://acme.test/orders")
        .header("x-requested-with", "XMLHttpRequest");
    is_json(&script.await, "a script");
    // A webhook that followed a redirect would believe it was delivered.
    let hook = app
        .post("https://acme.test/webhooks/pay")
        .header("accept", "*/*")
        .header("content-type", "application/json; charset=utf-8");
    is_json(&hook.await, "a webhook");
    untouched(&world);
}

#[laravel::test]
async fn maintenance_for_all_tenants_does_the_same_to_each_of_them() {
    let world = world(DOMAIN).await;
    world.start(MaintenanceScope::AllTenants).await;
    for host in ["acme.test", "bolt.test"] {
        for path in ["/", "/orders", "/nowhere"] {
            let response = world.get(&format!("{host}{path}")).await;
            leads_to(&response, 302, "/maintenance", path);
        }
        let page = world.get(&format!("{host}/maintenance")).await;
        assert_eq!(page.status().as_u16(), 503, "{host}");
    }
    untouched(&world);
}

#[laravel::test]
async fn other_tenants_the_central_domain_and_unknown_hosts_are_not_affected() {
    let world = world(DOMAIN).await;
    let before = world.get("bolt.test/").await.text();
    world.start(tenant("acme")).await;
    let page = world.get("bolt.test/").await;
    assert_eq!(page.status().as_u16(), 200);
    assert_eq!(page.text(), before);
    assert_eq!(world.get("admin.test/admin").await.text(), "a handler");
    for url in [
        "admin.test/maintenance",
        "nobody.test/",
        "nobody.test/maintenance",
    ] {
        assert_eq!(world.get(url).await.status().as_u16(), 404, "{url}");
    }
    world.start(MaintenanceScope::AllTenants).await;
    assert_eq!(world.get("admin.test/admin").await.text(), "a handler");
    // Central maintenance is for the application's own central routes.
    world.end(MaintenanceScope::AllTenants).await;
    world.end(tenant("acme")).await;
    world.start(MaintenanceScope::Central).await;
    assert_eq!(world.get("acme.test/").await.status().as_u16(), 200);
}

/// A suspended tenant looks like one that does not exist, in maintenance too.
#[laravel::test]
async fn a_suspended_tenant_stays_as_it_was() {
    let world = world(DOMAIN).await;
    for scope in [tenant("frozen"), MaintenanceScope::AllTenants] {
        world.start(scope).await;
        for path in ["/", "/orders", "/maintenance"] {
            let frozen = world.get(&format!("frozen.test{path}")).await;
            let nobody = world.get(&format!("nobody.test{path}")).await;
            assert_eq!(frozen.status().as_u16(), 404, "{path}");
            assert_eq!(frozen.text(), nobody.text(), "{path}");
        }
    }
}

/// The tenant's routes refuse as they always did, and nobody is told that it is maintenance.
#[laravel::test]
async fn a_state_that_cannot_be_read_still_refuses() {
    let world = world(DOMAIN).await;
    let broken = async || {
        let conn = laravel::db::connection("central").expect("central");
        let row = laravel::db::Values::new()
            .set("scope", "nonsense")
            .set("started_at", 1);
        let table = conn.table("tenancy_maintenance");
        table.insert(row).await.expect("a row");
    };
    world.app.scope(broken).await;
    world.forget().await;
    for path in ["/orders", "/api/orders", "/maintenance"] {
        let response = world.get(&format!("acme.test{path}")).await;
        assert_eq!(response.status().as_u16(), 503, "{path}");
        assert_eq!(response.text(), "Service Unavailable", "{path}");
    }
    assert_eq!(world.get("acme.test/").await.status().as_u16(), 404);
    untouched(&world);
}
