//! Limits, sign-out, roles, disabled operators, a changed token and rows written by hand.

use laravel::db::{Values, col};
use laravel::http::Method;
use laravel::testing::MakesHttpRequests;

use super::{BASE, COOKIE, ON, ORIGIN, Site, ViaProxy as _};
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::{self, Access, JOB_ID_LENGTH, PREFIX};
use crate::admin_console::secrets::hash_token;
use crate::admin_console::store::operators::{self, seal};
use crate::admin_console::tests::{TOKEN, central};
use crate::admin_console::{now, sign_in_link};
use crate::secret::Secret;

async fn status(site: &Site, cookie: &str) -> u16 {
    let page = site.get(&format!("{BASE}/tenants"), Some(cookie)).await;
    page.status().as_u16()
}

/// Moves one of the session's times `seconds` into the past.
async fn age(site: &Site, column: &'static str, seconds: i64) {
    site.app
        .scope(async || {
            central()
                .table("tenancy_admin_sessions")
                .filter(col("created_at").gt(0i64))
                .update(Values::new().set(column, now() - seconds))
                .await
                .expect("updates");
        })
        .await;
}

#[laravel::test]
async fn the_idle_limit_ends_a_session() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    age(&site, "last_seen_at", 890).await;
    assert_eq!(status(&site, &cookie).await, 200);
    // That request was written down, so the session lives on.
    age(&site, "last_seen_at", 901).await;
    assert_eq!(status(&site, &cookie).await, 404);
}

#[laravel::test]
async fn the_total_limit_ends_a_busy_session() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    assert_eq!(status(&site, &cookie).await, 200);
    // `expires_at` is the sign-in time plus the lifetime; here it has just passed.
    age(&site, "expires_at", 1).await;
    assert_eq!(status(&site, &cookie).await, 404);
}

#[laravel::test]
async fn sign_out_ends_the_session() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    let token = site.token(&cookie).await;
    let url = format!("{BASE}/sign-out");
    let response = site.post(&url, &[("csrf", &token)], Some(&cookie)).await;
    assert_eq!(response.status().as_u16(), 200, "{}", response.text());
    let cleared = response
        .header("set-cookie")
        .expect("the cookie is cleared");
    assert!(cleared.starts_with("__Host-tenancy_admin=;") && cleared.contains("Max-Age=0"));
    assert_eq!(status(&site, &cookie).await, 404);
    assert_eq!(site.count("tenancy_admin_sessions").await, 0);
    assert_eq!(site.audited("sign_out", "done").await, 1);
    let again = site.post(&url, &[("csrf", &token)], Some(&cookie)).await;
    assert_eq!(again.status().as_u16(), 404);
}

#[laravel::test]
async fn disable_ends_access_at_once() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    // Even a session row that survives is worth nothing once the operator is disabled.
    site.app
        .scope(async || {
            central()
                .table("tenancy_admin_operators")
                .filter(col("name").eq("alice"))
                .update(Values::new().set("disabled_at", now()))
                .await
                .expect("updates");
        })
        .await;
    assert_eq!(status(&site, &cookie).await, 404);
    let link = site.app.scope(async || sign_in_link("alice").await).await;
    assert!(link.is_err());

    site.app
        .scope(async || {
            let conn = central();
            operators::disable(&conn, &Secret::new(TOKEN), "alice", now())
                .await
                .expect("disables");
        })
        .await;
    assert_eq!(site.count("tenancy_admin_sessions").await, 0);
}

#[laravel::test]
async fn every_route_enforces_its_role() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    site.app
        .scope(async || {
            let conn = central();
            if conn.table("tenants").count().await.expect("counts") == 0 {
                let row = Values::new().set("id", "acme").set("status", "active");
                conn.table("tenants").insert(row).await.expect("a tenant");
            }
        })
        .await;
    for role in [AdminRole::Viewer, AdminRole::Operator, AdminRole::Owner] {
        // Written directly, seal and all: `save` would end the session.
        let key = Secret::new(TOKEN);
        site.app
            .scope(async || {
                central()
                    .table("tenancy_admin_operators")
                    .filter(col("name").eq("alice"))
                    .update(
                        Values::new()
                            .set("role", role.as_str())
                            .set("seal", seal(&key, "alice", role, None).expose()),
                    )
                    .await
                    .expect("updates");
            })
            .await;
        for entry in routes::own() {
            let Access::Session(least) = entry.access else {
                continue;
            };
            // Sign-out is covered above and would end the session here.
            if entry.pattern == "/sign-out" {
                assert_eq!(least, AdminRole::Viewer);
                continue;
            }
            // Only pages are opened here; the actions are in `actions.rs`. The job does not exist,
            // so its pages say 404 to a role that may ask.
            if entry.method != Method::GET {
                continue;
            }
            let path = entry
                .pattern
                .replace("{id}", "acme")
                .replace("{module}", "core")
                .replace("{error}", "1")
                .replace("{job}", &"a".repeat(JOB_ID_LENGTH));
            let url = format!("https://admin.test{PREFIX}{path}");
            let got = site.get(&url, Some(&cookie)).await.status().as_u16();
            let missing = (entry.pattern.contains("{job}") || entry.pattern.contains("{error}"))
                && got == 404;
            let allowed = missing || matches!(got, 200 | 303);
            assert_eq!(allowed, role >= least, "{url} as {role:?}: {got}");
        }
    }
}

#[laravel::test]
async fn a_new_token_ends_sessions_and_open_links() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    let (selector, key) = site.link().await;
    // The token is read at boot: a changed one takes effect with the restart.
    let new = TOKEN.replace('9', "8");
    let mut env = ON.to_vec();
    env.retain(|(name, _)| *name != "TENANCY_PRO_ADMIN_TOKEN");
    env.push(("TENANCY_PRO_ADMIN_TOKEN", new.as_str()));
    let app = site.scratch.app(&env);
    app.boot().await.expect("boots");
    let link = format!("{BASE}/sign-in/{selector}");
    for url in [format!("{BASE}/tenants"), link.clone()] {
        let response = app
            .get(url.as_str())
            .via_proxy()
            .cookie(COOKIE, &cookie)
            .await;
        assert_eq!(response.status().as_u16(), 404, "{url}");
    }
    let form = [
        ("key", key.as_str()),
        ("code", "000000"),
        ("token", new.as_str()),
    ];
    let posted = app
        .post(link.as_str())
        .via_proxy()
        .header("origin", ORIGIN)
        .form(form)
        .await;
    assert_eq!(posted.status().as_u16(), 404);
}

#[laravel::test]
async fn rows_written_by_hand_are_refused() {
    let site = Site::new().await;
    let id = "a".repeat(48);
    site.app
        .scope(async || {
            let conn = central();
            // As somebody who can write to the database but has no token would write them.
            let row = Values::new()
                .set("id_hash", hash_token(&id).expose())
                .set("operator", "alice")
                .set("csrf", "b".repeat(48))
                .set("created_at", now())
                .set("last_seen_at", now())
                .set("expires_at", now() + 600)
                .set("code_at", now())
                .set("failed_codes", 0i64);
            conn.table("tenancy_admin_sessions")
                .insert(row)
                .await
                .expect("inserts");
            let link = Values::new()
                .set("selector", "c".repeat(24))
                .set("operator", "alice")
                .set("verifier_hash", hash_token("key").expose())
                .set("attempts", 0i64)
                .set("expires_at", now() + 600);
            conn.table("tenancy_admin_sign_ins")
                .insert(link)
                .await
                .expect("inserts");
        })
        .await;
    assert_eq!(status(&site, &id).await, 404);
    let page = format!("{BASE}/sign-in/{}", "c".repeat(24));
    assert_eq!(site.get(&page, None).await.status().as_u16(), 404);

    // A real session's row moved to another operator is no session either.
    let cookie = site.sign_in().await;
    site.app
        .scope(async || {
            let conn = central();
            operators::save(
                &conn,
                &Secret::new(TOKEN),
                "mallory",
                AdminRole::Owner,
                now(),
            )
            .await
            .expect("saves");
            conn.table("tenancy_admin_sessions")
                .filter(col("operator").eq("alice"))
                .update(Values::new().set("operator", "mallory"))
                .await
                .expect("updates");
        })
        .await;
    assert_eq!(status(&site, &cookie).await, 404);
}
