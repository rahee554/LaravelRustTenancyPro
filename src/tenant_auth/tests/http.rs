//! The tenant's routes over HTTP, in the framework's real `web` group.

use std::collections::BTreeMap;

use laravel::Application;
use laravel::testing::{MakesHttpRequests, TestRequest, TestResponse};

use super::support::{CENTRAL_HOST, Scratch, issue, record};
use crate::impersonation::Purpose;
use crate::middleware::test_support::serial;
use crate::tenant::TenantId;
use crate::tenant_auth::SignIns;

const ACME: &str = "acme.example.com";
const GLOBEX: &str = "globex.example.com";
const IMPERSONATE: &str = "/tenancy/impersonate";

fn enter(app: &Application, host: &str, path: &str, token: &str) -> TestRequest {
    app.post(path)
        .header("host", host)
        .form(BTreeMap::from([("token", token)]))
}

/// Who `host` sees behind the cookies of `before`, as `<user> <actor>`, and the session id.
async fn who(app: &Application, host: &str, before: &TestResponse) -> (String, String) {
    let seen = app
        .get("/whoami")
        .header("host", host)
        .with_cookies_from(before)
        .await;
    seen.assert_status(200);
    let text = seen.text();
    let (who, session) = text.rsplit_once(' ').expect("`<user> <actor> <session>`");
    (who.to_owned(), session.to_owned())
}

async fn running(app: &Application, tenant: &str) -> usize {
    app.scope(async || {
        let sign_ins = laravel::resolve::<SignIns>().await.unwrap();
        let tenant = TenantId::new(tenant).unwrap();
        sign_ins.live(&tenant).await.unwrap().len()
    })
    .await
}

/// An impersonation of user 1 of `acme`, with the session it runs in.
async fn impersonated(app: &Application) -> TestResponse {
    let token = issue(app, "acme", "1", Purpose::Impersonation).await;
    let entered = enter(app, ACME, IMPERSONATE, &token).await;
    entered.assert_status(303);
    let (who, _) = who(app, ACME, &entered).await;
    assert_eq!(who, "1 support:7");
    assert_eq!(running(app, "acme").await, 1);
    entered
}

// Holding the std lock across awaits is the point: it keeps the whole test serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn a_session_of_one_tenant_is_a_guest_on_another_with_the_same_user_id() {
    let _serial = serial();
    let scratch = Scratch::new();
    let app = scratch.app().await;
    let signed_in = app.post("/login").header("host", ACME).await;
    signed_in.assert_status(200);
    assert_eq!(who(&app, ACME, &signed_in).await.0, "1 -");
    // User 1 exists on `globex` too, with the same fingerprint, and the store is shared.
    assert_eq!(who(&app, GLOBEX, &signed_in).await.0, "guest -");

    // The same for an impersonated session. The real impersonation is not ended by the attempt.
    let entered = impersonated(&app).await;
    assert_eq!(who(&app, GLOBEX, &entered).await.0, "guest -");
    assert_eq!(running(&app, "acme").await, 1);
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn a_link_signs_in_once_on_its_own_tenant_with_a_new_session() {
    let _serial = serial();
    let scratch = Scratch::new();
    let app = scratch.app().await;
    let token = issue(&app, "acme", "1", Purpose::Impersonation).await;

    // Opening the link signs nobody in, and the page may not be framed, cached or sent on.
    let page = app.get(IMPERSONATE).header("host", ACME).await;
    page.assert_status(200)
        .assert_header("cache-control", "no-store")
        .assert_header("referrer-policy", "no-referrer")
        .assert_header_contains("content-security-policy", "frame-ancestors 'none'");
    let (guest, first_session) = who(&app, ACME, &page).await;
    assert_eq!(guest, "guest -");

    // Refused without using the token up: another tenant, the other route, a cross-site form, a
    // central host, a wrong secret.
    enter(&app, GLOBEX, IMPERSONATE, &token)
        .await
        .assert_status(403);
    enter(&app, ACME, "/tenancy/handoff", &token)
        .await
        .assert_status(403);
    enter(&app, ACME, IMPERSONATE, &token)
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_status(403)
        .assert_header("x-csrf-error", "token-mismatch");
    enter(&app, CENTRAL_HOST, IMPERSONATE, &token)
        .await
        .assert_client_error();
    let wrong = format!("{}.{}", &token[..24], "x".repeat(48));
    let refused = enter(&app, ACME, IMPERSONATE, &wrong).await;
    refused.assert_status(403).assert_dont_see(&token[..24]);

    let entered = enter(&app, ACME, IMPERSONATE, &token)
        .with_cookies_from(&page)
        .await;
    entered
        .assert_status(303)
        .assert_header("location", "/dashboard");
    let (user, session) = who(&app, ACME, &entered).await;
    assert_eq!(user, "1 support:7");
    assert_ne!(session, first_session, "a new session id");
    assert_eq!(who(&app, ACME, &page).await.0, "guest -", "the old one");

    let second = enter(&app, ACME, IMPERSONATE, &token).await;
    second.assert_status(403);
    assert_eq!(who(&app, ACME, &second).await.0, "guest -");
    assert_eq!(record(&app).await, (None, Some(3_600)), "started, one hour");
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn an_impersonation_ends_by_leaving_signing_out_or_signing_in_as_another() {
    let _serial = serial();
    for (path, how) in [
        ("/tenancy/leave", "left"),
        ("/logout", "signed-out"),
        ("/login", "signed-out"),
    ] {
        let scratch = Scratch::new();
        let app = scratch.app().await;
        let entered = impersonated(&app).await;
        let after = app
            .post(path)
            .header("host", ACME)
            .header("x-user", "2")
            .with_cookies_from(&entered)
            .await;
        assert_eq!(running(&app, "acme").await, 0, "{path}");
        assert_eq!(record(&app).await.0.as_deref(), Some(how), "{path}");
        let now = if path == "/login" { "2 -" } else { "guest -" };
        assert_eq!(who(&app, ACME, &after).await.0, now, "{path}");
        // The cookies from before are worth nothing.
        assert_eq!(who(&app, ACME, &entered).await.0, "guest -", "{path}");
    }
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn the_central_side_ends_an_impersonation_at_its_next_request() {
    let _serial = serial();
    let scratch = Scratch::new();
    let app = scratch.app().await;
    let entered = impersonated(&app).await;
    app.scope(async || {
        let sign_ins = laravel::resolve::<SignIns>().await.unwrap();
        let (acme, globex) = (
            TenantId::new("acme").unwrap(),
            TenantId::new("globex").unwrap(),
        );
        let id = sign_ins.live(&acme).await.unwrap()[0].id.clone();
        assert!(!sign_ins.end(&id, &globex, "support:9").await.unwrap());
        assert!(sign_ins.end(&id, &acme, "support:9").await.unwrap());
        assert!(!sign_ins.end(&id, &acme, "support:9").await.unwrap());
        assert!(sign_ins.end(&id, &acme, " ").await.is_err());
    })
    .await;
    let next = app
        .get("/whoami")
        .header("host", ACME)
        .with_cookies_from(&entered)
        .await;
    next.assert_status(403);
    assert_eq!(who(&app, ACME, &next).await.0, "guest -");
    assert_eq!(record(&app).await.0.as_deref(), Some("support:9"));
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn a_handoff_is_an_ordinary_sign_in_and_a_missing_user_keeps_the_token() {
    let _serial = serial();
    let scratch = Scratch::new();
    let app = scratch.app().await;
    let token = issue(&app, "acme", "2", Purpose::Handoff).await;
    let entered = enter(&app, ACME, "/tenancy/handoff", &token).await;
    entered.assert_status(303);
    assert_eq!(who(&app, ACME, &entered).await.0, "2 -");
    assert_eq!(record(&app).await, (None, None), "no impersonated session");

    let nobody = issue(&app, "globex", "77", Purpose::Impersonation).await;
    for _ in 0..2 {
        enter(&app, GLOBEX, IMPERSONATE, &nobody)
            .await
            .assert_status(403);
    }
    assert_eq!(running(&app, "globex").await, 0);
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn a_user_who_is_no_member_of_the_tenant_loses_the_session() {
    let _serial = serial();
    let scratch = Scratch::new();
    let app = scratch.app().await;
    for (host, user, status) in [(ACME, "5", 200), (GLOBEX, "5", 403), (GLOBEX, "1", 200)] {
        let signed_in = app
            .post("/login")
            .header("host", host)
            .header("x-user", user)
            .await;
        let page = app
            .get("/members")
            .header("host", host)
            .with_cookies_from(&signed_in)
            .await;
        page.assert_status(status);
        let after = who(&app, host, &page).await.0;
        let expected = if status == 200 {
            format!("{user} -")
        } else {
            "guest -".to_owned()
        };
        assert_eq!(after, expected, "{host} {user}");
    }
    app.get("/members")
        .header("host", GLOBEX)
        .await
        .assert_status(200)
        .assert_see("guest");
}

/// The second line: an impersonated session in which somebody else is signed in does not go on.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn an_impersonated_session_is_only_good_for_the_approved_user() {
    let _serial = serial();
    let scratch = Scratch::new();
    let app = scratch.app().await;
    let entered = impersonated(&app).await;
    let other = BTreeMap::from([(
        "_auth",
        BTreeMap::from([("web", BTreeMap::from([("id", 9)]))]),
    )]);
    let next = app
        .get("/whoami")
        .header("host", ACME)
        .with_cookies_from(&entered)
        .with_session(&other)
        .await;
    next.assert_status(403);
    assert_eq!(who(&app, ACME, &next).await.0, "guest -");
    assert_eq!(running(&app, "acme").await, 0);
}
