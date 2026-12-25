//! Without a session the console cannot be told apart from an application that lacks it.

use laravel::Application;
use laravel::db::{Values, col};
use laravel::http::Method;
use laravel::testing::MakesHttpRequests;

use super::{BASE, CLIENT, COOKIE, ON, ORIGIN, PEER, Site, shape};
use crate::admin_console::routes::{self, JOB_ID_LENGTH, PREFIX, SELECTOR_LENGTH};
use crate::admin_console::tests::{Scratch, admin, central};

const METHODS: [Method; 7] = [
    Method::GET,
    Method::HEAD,
    Method::POST,
    Method::PUT,
    Method::PATCH,
    Method::DELETE,
    Method::OPTIONS,
];

/// Every path of the table, with an unknown selector, and two more below the prefix.
fn paths() -> Vec<String> {
    let selector = "a".repeat(SELECTOR_LENGTH);
    let mut paths: Vec<String> = routes::own()
        .map(|entry| {
            entry
                .pattern
                .replace("{selector}", &selector)
                .replace("{id}", "acme")
                .replace("{error}", "1")
                .replace("{module}", "core")
                .replace("{job}", &"a".repeat(JOB_ID_LENGTH))
        })
        .map(|path| format!("{PREFIX}{path}"))
        .collect();
    paths.push(PREFIX.to_owned());
    paths.push(format!("{PREFIX}/nothing"));
    paths
}

/// Each request must be answered as the same request for a page nobody has.
async fn walk(app: &Application, origin: &str, client: &str, cookie: Option<&str>) {
    for path in paths() {
        for method in METHODS {
            let send = async |url: String| {
                let request = app
                    .request(method.clone(), url.as_str())
                    .with_ip(PEER)
                    .header("x-forwarded-for", client)
                    .header("x-forwarded-proto", "https")
                    .header("origin", origin);
                match cookie {
                    Some(cookie) => request.cookie(COOKIE, cookie).await,
                    None => request.await,
                }
            };
            let here = send(format!("{origin}{path}")).await;
            let unknown = send(format!("{origin}/no-such-page")).await;
            assert_eq!(shape(&here), shape(&unknown), "{method} {path} on {origin}");
        }
    }
}

#[laravel::test]
async fn walk_every_route_without_a_session() {
    let site = Site::new().await;
    walk(&site.app, ORIGIN, CLIENT, None).await;
    walk(&site.app, ORIGIN, CLIENT, Some("no-such-session")).await;

    // Wrong host and wrong address, even with a live session.
    let cookie = site.sign_in().await;
    walk(&site.app, "https://other.test", CLIENT, Some(&cookie)).await;
    walk(&site.app, ORIGIN, "192.0.2.1", Some(&cookie)).await;

    // An expired session.
    site.app
        .scope(async || {
            central()
                .table("tenancy_admin_sessions")
                .filter(col("expires_at").gt(0i64))
                .update(Values::new().set("expires_at", 1i64))
                .await
                .expect("updates");
        })
        .await;
    walk(&site.app, ORIGIN, CLIENT, Some(&cookie)).await;
}

#[laravel::test]
async fn the_applications_own_fallback_stays() {
    let scratch = Scratch::new();
    drop(scratch.migrated().await);
    let app = scratch.build(&ON, Some(admin()), true);
    app.boot().await.expect("boots");
    walk(&app, ORIGIN, CLIENT, None).await;
}

#[laravel::test]
async fn with_the_console_off_the_application_answers_as_without_it() {
    let scratch = Scratch::new();
    drop(scratch.migrated().await);
    let without = scratch.build(&[], None, false);
    without.boot().await.expect("boots");
    // Unset, `false`, and everything set but the switch: the feature alone answers nothing.
    let mut full = ON.to_vec();
    full.retain(|(name, _)| *name != "TENANCY_PRO_ADMIN");
    let mut off = full.clone();
    off.push(("TENANCY_PRO_ADMIN", "false"));
    for env in [Vec::new(), full, off] {
        let with = scratch.app(&env);
        with.boot().await.expect("boots");
        same_answers(&with, &without).await;
    }
    assert!(BASE.to_string().ends_with(PREFIX));
}

async fn same_answers(with: &Application, without: &Application) {
    let mut all = paths();
    all.push("/".to_owned());
    for path in all {
        for method in METHODS {
            let url = format!("{ORIGIN}{path}");
            let on = with
                .request(method.clone(), url.as_str())
                .with_ip(PEER)
                .await;
            let off = without
                .request(method.clone(), url.as_str())
                .with_ip(PEER)
                .await;
            assert_eq!(shape(&on), shape(&off), "{method} {path}");
        }
    }
}
