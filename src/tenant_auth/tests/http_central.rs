//! The central routes over HTTP: who gets a link, and that the link works on the tenant.

use std::collections::BTreeMap;

use laravel::Application;
use laravel::testing::{MakesHttpRequests, TestRequest};

use super::support::{CENTRAL_HOST, Scratch, central};
use crate::middleware::test_support::serial;

const IMPERSONATION: &str = "/tenancy/issue/impersonation";
const HANDOFF: &str = "/tenancy/issue/handoff";

/// Route, staff signed in, customer signed in, fields.
type Case<'a> = (&'a str, bool, bool, &'a [(&'a str, &'a str)]);

fn ask(app: &Application, path: &str, fields: &[(&str, &str)]) -> TestRequest {
    let fields: BTreeMap<_, _> = fields.iter().copied().collect();
    app.post(path).header("host", CENTRAL_HOST).form(fields)
}

async fn stored(app: &Application) -> i64 {
    app.scope(async || {
        let conn = central();
        let count = conn.query("SELECT COUNT(*) FROM tenancy_sign_ins");
        count.scalar::<i64>().await.unwrap().unwrap()
    })
    .await
}

// Holding the std lock across awaits is the point: it keeps the whole test serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn the_policy_decides_and_every_no_looks_the_same() {
    let _serial = serial();
    let scratch = Scratch::new();
    let app = scratch.app().await;
    let acme = [("tenant", "acme"), ("user", "1")];
    let cases: [Case<'_>; 10] = [
        (IMPERSONATION, false, true, &acme[..]),
        (
            IMPERSONATION,
            true,
            false,
            &[("tenant", "acme"), ("user", "9")],
        ),
        (IMPERSONATION, true, false, &[("tenant", "acme")]),
        (
            IMPERSONATION,
            true,
            false,
            &[("tenant", "closed"), ("user", "1")],
        ),
        (
            IMPERSONATION,
            true,
            false,
            &[("tenant", "nobody"), ("user", "1")],
        ),
        (
            IMPERSONATION,
            true,
            false,
            &[("tenant", "../x"), ("user", "1")],
        ),
        (IMPERSONATION, true, false, &[("user", "1")]),
        (
            IMPERSONATION,
            true,
            false,
            &[
                ("tenant", "acme"),
                ("user", "1"),
                ("redirect", "//evil.example"),
            ],
        ),
        (HANDOFF, true, false, &acme[..]),
        (HANDOFF, false, true, &[("tenant", "globex")]),
    ];
    let mut answers = Vec::new();
    for (path, staff, customer, fields) in cases {
        let mut request = ask(&app, path, fields);
        if staff {
            request = request.header("x-staff", "7");
        }
        if customer {
            request = request.header("x-customer", "yes");
        }
        let answer = request.await;
        answer.assert_status(403);
        answers.push(answer.text());
    }
    answers.dedup();
    assert_eq!(answers.len(), 1, "{answers:?}");

    // Not from another site, and not on a tenant's host.
    ask(&app, IMPERSONATION, &acme)
        .header("x-staff", "7")
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_status(403)
        .assert_header("x-csrf-error", "token-mismatch");
    ask(&app, IMPERSONATION, &acme)
        .header("x-staff", "7")
        .header("host", "acme.example.com")
        .await
        .assert_status(404);
    assert_eq!(stored(&app).await, 0, "no token was made");
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn an_issued_link_works_on_the_tenant() {
    let _serial = serial();
    let scratch = Scratch::new();
    let app = scratch.app().await;
    for (path, header, route, who) in [
        (
            IMPERSONATION,
            "x-staff",
            "/tenancy/impersonate",
            "3 support:7",
        ),
        (HANDOFF, "x-customer", "/tenancy/handoff", "2 -"),
    ] {
        // For a handoff the `user` field is ignored: the policy says who it is.
        let fields = [
            ("tenant", "acme"),
            ("user", "3"),
            ("redirect", "/orders?a=b"),
        ];
        let sent = ask(&app, path, &fields).header(header, "7").await;
        sent.assert_status(303)
            .assert_header("cache-control", "no-store");
        let location = sent.header("location").expect("a redirect").to_owned();
        let (page, token) = location.split_once('#').expect("a token behind a #");
        assert_eq!(page, format!("https://acme.example.com{route}"));

        let entered = app
            .post(route)
            .header("host", "acme.example.com")
            .form(BTreeMap::from([("token", token)]))
            .await;
        entered
            .assert_status(303)
            .assert_header("location", "/orders?a=b");
        let seen = app
            .get("/whoami")
            .header("host", "acme.example.com")
            .with_cookies_from(&entered)
            .await;
        assert!(seen.text().starts_with(who), "{path}: {}", seen.text());
    }
}

/// The policy refuses user 9. The tenant's lookup also finds user 9 for `09` and `+9`.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn another_spelling_of_a_refused_user_signs_nobody_in() {
    let _serial = serial();
    let scratch = Scratch::new();
    let app = scratch.app().await;
    let acme = "acme.example.com";
    for (user, status, who) in [
        ("09", 403, "guest -"),
        ("+9", 403, "guest -"),
        ("03", 403, "guest -"),
        ("3", 303, "3 support:7"),
    ] {
        let sent = ask(&app, IMPERSONATION, &[("tenant", "acme"), ("user", user)])
            .header("x-staff", "7")
            .await;
        sent.assert_status(303);
        let location = sent.header("location").expect("a redirect").to_owned();
        let (_, token) = location.split_once('#').expect("a token behind a #");
        let entered = app
            .post("/tenancy/impersonate")
            .header("host", acme)
            .form(BTreeMap::from([("token", token)]))
            .await;
        entered.assert_status(status);
        let seen = app
            .get("/whoami")
            .header("host", acme)
            .with_cookies_from(&entered)
            .await;
        assert!(seen.text().starts_with(who), "{user}: {}", seen.text());
    }
    let used = app
        .scope(async || {
            let conn = central();
            let used =
                conn.query("SELECT COUNT(*) FROM tenancy_sign_ins WHERE consumed_at IS NOT NULL");
            used.scalar::<i64>().await.unwrap().unwrap()
        })
        .await;
    assert_eq!(used, 1, "a refused spelling uses no token");
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn a_session_made_on_a_tenant_gets_no_link() {
    let _serial = serial();
    let scratch = Scratch::new();
    let app = scratch.app().await;
    let stamp = BTreeMap::from([("tenancy_pro", BTreeMap::from([("tenant_id", "acme")]))]);
    ask(&app, IMPERSONATION, &[("tenant", "acme"), ("user", "1")])
        .header("x-staff", "7")
        .with_session(&stamp)
        .await
        .assert_status(403);
    ask(&app, HANDOFF, &[("tenant", "acme")])
        .header("x-customer", "yes")
        .with_session(&stamp)
        .await
        .assert_status(403);
    assert_eq!(stored(&app).await, 0, "no token was made");
}
