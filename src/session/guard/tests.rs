//! The guard over HTTP, in the framework's real `web` group (`EncryptCookies`, `StartSession`,
//! `PreventRequestForgery`). The test environment's `memory` session driver
//! (`laravel-rust-0.5.0/src/foundation/mod.rs:453`) is one store for every tenant, so without the
//! guard a cookie copied from one tenant would carry its session to another: the guard alone
//! stops it here.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::Application;
use laravel::session::Session;
use laravel::testing::{MakesHttpRequests, TestResponse};

use super::*;
use crate::pool::tests::tenant;

/// Test-only stand-in for the resolver: puts the tenant named in `x-test-tenant` into the request
/// extensions. Without the header there is no tenant context.
struct FakeResolver;

impl Middleware for FakeResolver {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        if let Some(id) = request.header("x-test-tenant").map(str::to_owned) {
            request
                .extensions_mut()
                .insert(TenantContext::new(Arc::new(tenant(&id))));
        }
        Ok(next.run(request).await)
    }
}

/// Calls of the handlers that only `missing_tenant_or_session_fails_closed` requests, so tests
/// running in parallel do not move it.
static FAIL_CLOSED_CALLS: AtomicUsize = AtomicUsize::new(0);

async fn login(session: Session) -> String {
    session.put("user", "alice");
    session.id()
}

/// Answers `<user or guest> <session id>`.
async fn whoami(session: Session) -> String {
    let user = session
        .get::<String>("user")
        .unwrap_or_else(|| "guest".to_owned());
    format!("{user} {}", session.id())
}

async fn guarded(_session: Session) -> &'static str {
    FAIL_CLOSED_CALLS.fetch_add(1, Ordering::SeqCst);
    "ran"
}

async fn sessionless() -> &'static str {
    FAIL_CLOSED_CALLS.fetch_add(1, Ordering::SeqCst);
    "ran"
}

fn create() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_middleware(|middleware, _| {
            middleware.web(|group| {
                group.prepend(FakeResolver);
                group.append(TenantSessionGuard);
            });
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/login", login);
                route.get("/whoami", whoami);
                route.get("/guarded", guarded);
            });
            routing.routes(|route| {
                route
                    .get("/sessionless", sessionless)
                    .middleware(FakeResolver)
                    .middleware(TenantSessionGuard);
            });
        })
        .create()
}

fn tenant_key(response: &TestResponse) -> Option<&str> {
    response.session(TENANT_KEY).and_then(|v| v.as_str())
}

fn body(response: &TestResponse) -> (String, String) {
    let text = response.text();
    let (user, id) = text.split_once(' ').expect("`<user> <id>`");
    (user.to_owned(), id.to_owned())
}

#[laravel::test(app = create)]
async fn a_session_created_for_one_tenant_is_rejected_under_another(app: Application) {
    // Tenant A signs in; the session is stamped with A.
    let created = app.get("/login").header("x-test-tenant", "acme").await;
    created.assert_status(200);
    let session_a = created.text();
    assert_eq!(tenant_key(&created), Some("acme"));

    // Same cookie, same tenant: the session is kept.
    let again = app
        .get("/whoami")
        .header("x-test-tenant", "acme")
        .with_cookies_from(&created)
        .await;
    again.assert_status(200);
    assert_eq!(body(&again), ("alice".to_owned(), session_a.clone()));

    // Same cookie, tenant B: the session is dropped. B sees a guest with a new session id, and the
    // session now belongs to B.
    let copied = app
        .get("/whoami")
        .header("x-test-tenant", "globex")
        .with_cookies_from(&created)
        .await;
    copied.assert_status(200);
    let (user, session_b) = body(&copied);
    assert_eq!(user, "guest");
    assert_ne!(session_b, session_a, "a new session id");
    assert_eq!(tenant_key(&copied), Some("globex"));
    assert!(copied.session("user").is_none(), "A's data is gone");

    // And back: B's cookie on A is a guest too.
    let back = app
        .get("/whoami")
        .header("x-test-tenant", "acme")
        .with_cookies_from(&copied)
        .await;
    back.assert_status(200);
    assert_eq!(body(&back).0, "guest");
    assert_eq!(tenant_key(&back), Some("acme"));
}

#[laravel::test(app = create)]
async fn a_session_without_a_tenant_or_with_a_foreign_one_is_reset(app: Application) {
    let user = BTreeMap::from([("user", "mallory")]);
    let stamped =
        |id: &'static str| BTreeMap::from([("tenancy_pro", BTreeMap::from([("tenant_id", id)]))]);

    // No tenant key (a session issued before the guard existed): never adopted.
    let unstamped = app
        .get("/whoami")
        .header("x-test-tenant", "acme")
        .with_session(&user)
        .await;
    assert_eq!(body(&unstamped).0, "guest");
    assert_eq!(tenant_key(&unstamped), Some("acme"));

    // Another tenant's key: reset.
    let foreign = app
        .get("/whoami")
        .header("x-test-tenant", "acme")
        .with_session(&user)
        .with_session(stamped("globex"))
        .await;
    assert_eq!(body(&foreign).0, "guest");
    assert_eq!(tenant_key(&foreign), Some("acme"));

    // The tenant's own key: kept.
    let own = app
        .get("/whoami")
        .header("x-test-tenant", "acme")
        .with_session(&user)
        .with_session(stamped("acme"))
        .await;
    assert_eq!(body(&own).0, "mallory");
}

#[laravel::test(app = create)]
async fn missing_tenant_or_session_fails_closed(app: Application) {
    // No tenant context: refused before the handler, whatever the session holds.
    app.get("/guarded").await.assert_status(404);
    app.get("/guarded")
        .with_session(BTreeMap::from([("user", "alice")]))
        .await
        .assert_status(404);
    // A tenant but no session (route outside the `web` group): an error, not a pass.
    app.get("/sessionless")
        .header("x-test-tenant", "acme")
        .await
        .assert_status(500);
    assert_eq!(
        FAIL_CLOSED_CALLS.load(Ordering::SeqCst),
        0,
        "handler not run"
    );
}
