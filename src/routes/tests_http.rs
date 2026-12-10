//! Boot-level route tests: a real `laravel::Application`, the real group helpers and middleware,
//! in-process requests.
//!
//! Test-request helper: `MakesHttpRequests::get` returns a `TestRequest` whose
//! `header(name, value)` replaces a header (`laravel-rust-0.3.0/src/testing/request.rs:196`); a
//! `Host` header sends the request to that host (`testing/request.rs:41-42`, `:169`). Handlers read
//! it through `Request::host` (`laravel-rust-http-0.3.0/src/http/request.rs:487`).

use std::sync::{Arc, LazyLock};

use laravel::Application;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::testing::MakesHttpRequests;
use laravel::time::ExactDuration;

use super::*;
use crate::middleware::{ConnectionSettings, TenantConnection, TenantContext};
use crate::modules::{ModuleCatalog, ModuleSpec, TenantModules};
use crate::pool::tests::tenant;
use crate::pool::{PoolBudget, PoolLimits};
use crate::visibility::ModuleGate;

static POOLS: LazyLock<PoolBudget> =
    LazyLock::new(|| PoolBudget::new(PoolLimits::new(3, 300, 100).unwrap()));

fn catalog() -> ModuleCatalog {
    ModuleCatalog::new([
        ModuleSpec::new("inventory").unwrap(),
        ModuleSpec::new("serials")
            .unwrap()
            .requires("inventory")
            .unwrap(),
        ModuleSpec::new("clothing-sizes")
            .unwrap()
            .requires("inventory")
            .unwrap(),
    ])
    .unwrap()
}

/// Stands in for tenant resolution. `x-test-tenant: <id>` injects a `TenantContext`;
/// `x-test-modules: a,b` injects the tenant's `TenantModules`.
struct FakeResolver;

impl Middleware for FakeResolver {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        if let Some(id) = request.header("x-test-tenant").map(str::to_owned) {
            request
                .extensions_mut()
                .insert(TenantContext::new(Arc::new(tenant(&id))));
        }
        if let Some(list) = request.header("x-test-modules").map(str::to_owned) {
            let keys: Vec<&str> = list.split(',').filter(|k| !k.is_empty()).collect();
            let modules = TenantModules::from_selection(&catalog(), keys).unwrap();
            request.extensions_mut().insert(modules);
        }
        Ok(next.run(request).await)
    }
}

fn app() -> Application {
    let central = CentralDomains::parse(["admin.example.com", "admin2.example.com"]).unwrap();
    let tenancy = TenantConnection::new(
        POOLS.clone(),
        ConnectionSettings {
            acquire_timeout: ExactDuration::default(),
            idle_timeout: ExactDuration::default(),
        },
    );
    Application::configure()
        .replace_env(laravel::config::Env::default())
        // The framework rejects untrusted hosts with 400 (`http/middleware/hosts.rs:17-23`).
        .with_middleware(|middleware, _| {
            middleware.trust_hosts(["*.example.com"]);
        })
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                route.middleware(FakeResolver).group(|route| {
                    central_only(route, &central, |r| {
                        r.get("/admin", || async { "central" });
                        r.get("/both", || async { "central-wins" });
                    })
                    .unwrap();
                    tenant_only(route, &central, &tenancy, |r| {
                        r.get("/orders", || async { "tenant" });
                        r.middleware(ModuleGate::new("serials").unwrap())
                            .group(|r| {
                                r.get("/serials", || async { "serials" });
                            });
                    });
                    let none = UniversalMarker::new(UniversalRule::NoData, "status page").unwrap();
                    universal_no_data(route, &none, |r| {
                        r.get("/status", || async { "status" });
                        r.get("/both", || async { "any" });
                    })
                    .unwrap();
                    let split = UniversalMarker::new(UniversalRule::HostSplit, "login").unwrap();
                    universal_split(
                        route,
                        &split,
                        &central,
                        &tenancy,
                        |r| {
                            r.get("/login", || async { "login-central" });
                        },
                        |r| {
                            r.get("/login", || async { "login-tenant" });
                        },
                    )
                    .unwrap();
                });
            });
        })
        .create()
}

const CENTRAL: &str = "admin.example.com";
const CENTRAL_2: &str = "admin2.example.com";
const TENANT: &str = "acme.example.com";
const UNKNOWN: &str = "nobody.example.com";

// Holding the std lock across awaits is the point: the database manager is process-global.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn central_route_is_404_on_tenant_and_unknown_hosts_and_with_a_tenant_context() {
    let _serial = crate::middleware::test_support::serial();
    let app = app();
    app.get("/admin")
        .header("host", CENTRAL)
        .await
        .assert_ok()
        .assert_see("central");
    app.get("/admin")
        .header("host", CENTRAL_2)
        .await
        .assert_ok();
    app.get("/admin")
        .header("host", TENANT)
        .await
        .assert_status(404);
    app.get("/admin")
        .header("host", UNKNOWN)
        .await
        .assert_status(404);
    app.get("/admin")
        .header("host", TENANT)
        .header("x-test-tenant", "acme")
        .await
        .assert_status(404);
    // A tenant context on a central host is refused too.
    app.get("/admin")
        .header("host", CENTRAL)
        .header("x-test-tenant", "acme")
        .await
        .assert_status(404);
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn tenant_only_route_is_404_on_central_hosts_and_without_a_tenant() {
    let _serial = crate::middleware::test_support::serial();
    let app = app();
    app.get("/orders")
        .header("host", TENANT)
        .header("x-test-tenant", "acme")
        .await
        .assert_ok()
        .assert_see("tenant");
    app.get("/orders")
        .header("host", TENANT)
        .await
        .assert_status(404);
    app.get("/orders")
        .header("host", UNKNOWN)
        .await
        .assert_status(404);
    app.get("/orders")
        .header("host", CENTRAL)
        .await
        .assert_status(404);
    app.get("/orders")
        .header("host", CENTRAL_2)
        .header("x-test-tenant", "acme")
        .await
        .assert_status(404);
    app.get("/orders")
        .header("host", CENTRAL)
        .header("x-test-tenant", "acme")
        .await
        .assert_status(404);
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn universal_no_data_answers_on_every_host() {
    let _serial = crate::middleware::test_support::serial();
    let app = app();
    for host in [CENTRAL, TENANT, UNKNOWN] {
        app.get("/status")
            .header("host", host)
            .await
            .assert_ok()
            .assert_see("status");
    }
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn universal_split_picks_the_handler_by_host() {
    let _serial = crate::middleware::test_support::serial();
    let app = app();
    app.get("/login")
        .header("host", CENTRAL)
        .await
        .assert_ok()
        .assert_see("login-central");
    app.get("/login")
        .header("host", TENANT)
        .header("x-test-tenant", "acme")
        .await
        .assert_ok()
        .assert_see("login-tenant");
    app.get("/login")
        .header("host", TENANT)
        .await
        .assert_status(404);
    app.get("/login")
        .header("host", UNKNOWN)
        .await
        .assert_status(404);
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn central_domain_route_wins_over_the_domainless_route_on_central_hosts_only() {
    let _serial = crate::middleware::test_support::serial();
    let app = app();
    for host in [CENTRAL, CENTRAL_2] {
        app.get("/both")
            .header("host", host)
            .await
            .assert_ok()
            .assert_see("central-wins");
    }
    app.get("/both")
        .header("host", TENANT)
        .await
        .assert_ok()
        .assert_see("any");
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn module_guarded_tenant_route_is_404_for_the_tenant_without_the_module() {
    let _serial = crate::middleware::test_support::serial();
    let app = app();
    // Tenant A (clothing-sizes) lacks "serials": 404. Tenant B (serials): 200.
    app.get("/serials")
        .header("host", TENANT)
        .header("x-test-tenant", "a")
        .header("x-test-modules", "clothing-sizes")
        .await
        .assert_status(404);
    app.get("/serials")
        .header("host", "globex.example.com")
        .header("x-test-tenant", "b")
        .header("x-test-modules", "serials")
        .await
        .assert_ok()
        .assert_see("serials");
    // Tenant context without modules, and no tenant at all, fail closed.
    app.get("/serials")
        .header("host", TENANT)
        .header("x-test-tenant", "a")
        .await
        .assert_status(404);
    app.get("/serials")
        .header("host", TENANT)
        .header("x-test-modules", "serials")
        .await
        .assert_status(404);
    app.get("/serials")
        .header("host", CENTRAL)
        .header("x-test-tenant", "b")
        .header("x-test-modules", "serials")
        .await
        .assert_status(404);
}
