//! Sign-in links and codes.

use laravel::db::{Values, col};

use super::{BASE, COOKIE, ORIGIN, Site, ViaProxy as _};
use crate::admin_console::routes::PREFIX;
use crate::admin_console::tests::{TOKEN, central};

const WRONG: &str = "The key or the code is not right";

#[laravel::test]
async fn a_link_and_a_code_sign_in() {
    let site = Site::new().await;
    let (selector, key) = site.link().await;
    let url = format!("{BASE}/sign-in/{selector}");

    // Looking at the page, any number of times, uses nothing up.
    for _ in 0..6 {
        let page = site.get(&url, None).await;
        assert_eq!(page.status().as_u16(), 200);
        assert!(page.text().contains("name=\"code\""));
        assert!(!page.text().contains(&key) && !page.text().contains("alice"));
    }
    for asset in ["app.css", "app.js"] {
        let response = site.get(&format!("{url}/{asset}"), None).await;
        assert_eq!(response.status().as_u16(), 200, "{asset}");
    }

    let response = site.submit(&selector, &key, &site.code()).await;
    assert_eq!(response.status().as_u16(), 303, "{}", response.text());
    assert_eq!(
        response.header("location"),
        Some(format!("{PREFIX}/tenants").as_str())
    );
    let cookie = response.cookie(COOKIE).expect("a cookie");
    let page = site.get(&format!("{BASE}/tenants"), Some(&cookie)).await;
    assert!(page.text().contains("alice") && page.text().contains("owner"));
    let home = site.get(&BASE.to_string(), Some(&cookie)).await;
    assert_eq!(
        home.header("location"),
        Some(format!("{PREFIX}/tenants").as_str())
    );
    assert_eq!(site.audited("sign_in", "done").await, 1);
    assert_eq!(site.audited("link.create", "done").await, 1);
}

#[laravel::test]
async fn one_link_signs_in_once() {
    let site = Site::new().await;
    let (selector, key) = site.link().await;
    let code = site.code();
    assert_eq!(
        site.submit(&selector, &key, &code).await.status().as_u16(),
        303
    );
    // A used link reads like a wrong value.
    let again = site.submit(&selector, &key, &code).await;
    assert_eq!(again.status().as_u16(), 422);
    assert!(again.text().contains(WRONG));
    assert_eq!(again.cookie(COOKIE), None);
    assert_eq!(site.count("tenancy_admin_sessions").await, 1);
}

#[laravel::test]
async fn parallel_sign_ins_with_one_link_give_one_session() {
    let site = Site::new().await;
    let (selector, key) = site.link().await;
    let code = site.code();
    let (first, second) = futures_util::future::join(
        site.submit(&selector, &key, &code),
        site.submit(&selector, &key, &code),
    )
    .await;
    let signed_in = [first, second]
        .iter()
        .filter(|response| response.cookie(COOKIE).is_some())
        .count();
    assert_eq!(signed_in, 1);
    assert_eq!(site.count("tenancy_admin_sessions").await, 1);
}

#[laravel::test]
async fn an_expired_or_replaced_link_does_not_answer() {
    let site = Site::new().await;
    let (old, old_key) = site.link().await;
    let (new, new_key) = site.link().await;
    let replaced = site.submit(&old, &old_key, &site.code()).await;
    assert_eq!(replaced.status().as_u16(), 404);

    // Only a hash of the selector is stored; the replaced link is gone, so this is the one row.
    assert_eq!(site.count("tenancy_admin_sign_ins").await, 1);
    let expired = Values::new().set("expires_at", 1i64);
    site.change_rows("tenancy_admin_sign_ins", expired).await;
    let page = site.get(&format!("{BASE}/sign-in/{new}"), None).await;
    assert_eq!(page.status().as_u16(), 404);
    let late = site.submit(&new, &new_key, &site.code()).await;
    assert_eq!(late.status().as_u16(), 404);
    assert_eq!(site.count("tenancy_admin_sessions").await, 0);
}

#[laravel::test]
async fn fifth_wrong_try_burns_the_link() {
    let site = Site::new().await;
    let (selector, key) = site.link().await;
    let guessed = "a".repeat(key.len());
    // Guessed keys and wrong codes count alike and read alike.
    let tries = [
        (guessed.as_str(), site.code()),
        (key.as_str(), site.wrong_code().to_owned()),
        ("short", site.code()),
        (key.as_str(), "12345".to_owned()),
        (guessed.as_str(), site.wrong_code().to_owned()),
    ];
    for (key, code) in &tries {
        let response = site.submit(&selector, key, code).await;
        assert_eq!(response.status().as_u16(), 422);
        assert!(response.text().contains(WRONG));
        assert_eq!(response.cookie(COOKIE), None);
    }
    // The link is burnt: right values now read like wrong ones, and its page is gone.
    let sixth = site.submit(&selector, &key, &site.code()).await;
    assert_eq!(sixth.status().as_u16(), 422);
    assert_eq!(sixth.cookie(COOKIE), None);
    let page = site.get(&format!("{BASE}/sign-in/{selector}"), None).await;
    assert_eq!(page.status().as_u16(), 404);
    assert_eq!(site.count("tenancy_admin_sessions").await, 0);
    assert_eq!(site.audited("sign_in", "failed").await, 5);
}

#[laravel::test]
async fn the_fifth_try_is_a_real_try() {
    let site = Site::new().await;
    let (selector, key) = site.link().await;
    for _ in 0..4 {
        site.submit(&selector, &key, site.wrong_code()).await;
    }
    let fifth = site.submit(&selector, &key, &site.code()).await;
    assert_eq!(fifth.status().as_u16(), 303, "{}", fifth.text());
}

#[laravel::test]
async fn a_code_works_once() {
    let site = Site::new().await;
    let code = site.code();
    let (selector, key) = site.link().await;
    assert_eq!(
        site.submit(&selector, &key, &code).await.status().as_u16(),
        303
    );
    let (selector, key) = site.link().await;
    let replayed = site.submit(&selector, &key, &code).await;
    assert_eq!(replayed.status().as_u16(), 422);
    assert!(replayed.text().contains(WRONG));
    assert_eq!(site.count("tenancy_admin_sessions").await, 1);
}

#[laravel::test]
async fn a_sign_in_from_another_origin_takes_no_try() {
    use laravel::testing::MakesHttpRequests;

    let site = Site::new().await;
    let (selector, key) = site.link().await;
    let url = format!("{BASE}/sign-in/{selector}");
    let form = [
        ("key", key.as_str()),
        ("code", "000000"),
        ("token", super::TOKEN),
    ];
    for origin in [None, Some("null"), Some("https://tenant.admin.test")] {
        let mut request = site.app.post(url.as_str()).via_proxy().form(form);
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        assert_eq!(request.await.status().as_u16(), 403, "{origin:?}");
    }
    assert_ne!(ORIGIN, "https://tenant.admin.test");
    let response = site.submit(&selector, &key, &site.code()).await;
    assert_eq!(response.status().as_u16(), 303);
    assert_eq!(site.audited("request.refused", "refused").await, 3);
}

#[laravel::test]
async fn a_right_link_and_code_with_a_wrong_token_is_refused() {
    let site = Site::new().await;
    let (selector, key) = site.link().await;
    let other = TOKEN.replace('9', "8");
    let mut bodies = Vec::new();
    for token in ["", other.as_str()] {
        let response = site.submit_with(&selector, &key, &site.code(), token).await;
        assert_eq!(response.status().as_u16(), 422);
        assert_eq!(response.cookie(COOKIE), None);
        bodies.push(response.text());
    }
    // A wrong code answers with the very same page, so nothing tells which was wrong.
    let code = site.submit(&selector, &key, site.wrong_code()).await;
    assert_eq!(code.status().as_u16(), 422);
    assert!(bodies.iter().all(|body| *body == code.text()));
    // All three counted: two more burn the link.
    for _ in 0..2 {
        site.submit_with(&selector, &key, &site.code(), "").await;
    }
    let late = site.submit(&selector, &key, &site.code()).await;
    assert_eq!(late.status().as_u16(), 422);
    assert_eq!(site.count("tenancy_admin_sessions").await, 0);
}

#[laravel::test]
async fn a_live_link_answers_no_other_method_host_or_address() {
    use laravel::http::Method;
    use laravel::testing::MakesHttpRequests;

    let site = Site::new().await;
    let (selector, _) = site.link().await;
    let url = format!("{BASE}/sign-in/{selector}");
    for method in [Method::HEAD, Method::OPTIONS, Method::PUT] {
        let here = site
            .app
            .request(method.clone(), url.as_str())
            .via_proxy()
            .await;
        let unknown = site
            .app
            .request(method.clone(), format!("{ORIGIN}/no-such-page").as_str())
            .via_proxy()
            .await;
        assert_eq!(super::shape(&here), super::shape(&unknown), "{method}");
    }
    let elsewhere = url.replace("admin.test", "other.test");
    assert_eq!(site.get(&elsewhere, None).await.status().as_u16(), 404);
    let stranger = site
        .app
        .get(url.as_str())
        .with_ip(super::PEER)
        .header("x-forwarded-for", "192.0.2.1")
        .header("x-forwarded-proto", "https")
        .await;
    assert_eq!(stranger.status().as_u16(), 404);
    assert_eq!(site.get(&url, None).await.status().as_u16(), 200);
}

#[laravel::test]
async fn times_moved_by_hand_open_nothing() {
    let site = Site::new().await;
    let later = crate::admin_console::now() + 100_000;
    let (selector, key) = site.link().await;
    let moved = Values::new().set("expires_at", later);
    site.change_rows("tenancy_admin_sign_ins", moved).await;
    let posted = site.submit(&selector, &key, &site.code()).await;
    assert_eq!(posted.status().as_u16(), 422);
    assert_eq!(site.count("tenancy_admin_sessions").await, 0);

    for column in ["expires_at", "code_at"] {
        let (selector, key) = site.link().await;
        let response = site.submit(&selector, &key, &site.code()).await;
        let cookie = response.cookie(COOKIE).expect("a cookie");
        let moved = Values::new().set(column, later);
        site.change_rows("tenancy_admin_sessions", moved).await;
        let page = site.get(&format!("{BASE}/tenants"), Some(&cookie)).await;
        assert_eq!(page.status().as_u16(), 404, "{column}");
        site.app
            .scope(async || {
                central()
                    .table("tenancy_admin_factors")
                    .filter(col("operator").eq("alice"))
                    .update(Values::new().set("last_step", 0i64))
                    .await
                    .expect("updates");
            })
            .await;
    }
}

impl Site {
    /// Writes into every row of a table, as somebody with the database but no token could.
    async fn change_rows(&self, table: &'static str, values: Values) {
        self.app
            .scope(async || {
                central()
                    .table(table)
                    .filter(col("expires_at").gt(0i64))
                    .update(values)
                    .await
                    .expect("updates");
            })
            .await;
    }
}
