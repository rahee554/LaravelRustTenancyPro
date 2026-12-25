//! Changes need the console's own origin and the session's token.

use laravel::testing::MakesHttpRequests;

use super::{BASE, COOKIE, ORIGIN, Site, ViaProxy as _};
use crate::admin_console::routes::{self, Access, CheckLevel, JOB_ID_LENGTH, PREFIX};

/// Every change behind a session.
fn changes() -> Vec<String> {
    routes::own()
        .filter(|entry| entry.level != CheckLevel::Read && entry.access != Access::Link)
        .map(|entry| {
            let path = entry
                .pattern
                .replace("{id}", "acme")
                .replace("{error}", "1")
                .replace("{module}", "core")
                .replace("{job}", &"a".repeat(JOB_ID_LENGTH));
            format!("https://admin.test{PREFIX}{path}")
        })
        .collect()
}

#[laravel::test]
async fn every_change_without_csrf() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    let token = site.token(&cookie).await;
    let other = site.sign_in_second().await;
    assert!(!changes().is_empty());
    for url in changes() {
        let cases = [
            (Some(ORIGIN), None),
            (Some(ORIGIN), Some(other.as_str())),
            (Some(ORIGIN), Some("")),
            (None, Some(token.as_str())),
            (Some("null"), Some(token.as_str())),
            (Some("https://tenant.admin.test"), Some(token.as_str())),
        ];
        for (origin, sent) in cases {
            let mut request = site
                .app
                .post(url.as_str())
                .via_proxy()
                .cookie(COOKIE, &cookie);
            if let Some(origin) = origin {
                request = request.header("origin", origin);
            }
            let response = match sent {
                Some(sent) => request.form([("csrf", sent)]).await,
                None => request.await,
            };
            assert_eq!(response.status().as_u16(), 403, "{url} {origin:?}");
        }
        // Nothing changed: the session still works.
        let page = site.get(&format!("{BASE}/tenants"), Some(&cookie)).await;
        assert_eq!(page.status().as_u16(), 200);
    }
}

#[laravel::test]
async fn a_form_that_is_too_large_or_of_another_kind_is_not_read() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    let token = site.token(&cookie).await;
    let url = format!("{BASE}/sign-out");
    let large = "x".repeat(20 * 1024);
    let form = [("csrf", token.as_str()), ("more", large.as_str())];
    let response = site.post(&url, &form, Some(&cookie)).await;
    assert_eq!(response.status().as_u16(), 403);
    let response = site
        .app
        .post(url.as_str())
        .via_proxy()
        .cookie(COOKIE, &cookie)
        .header("origin", ORIGIN)
        .header("content-type", "text/plain")
        .body(format!("csrf={token}"))
        .await;
    assert_eq!(response.status().as_u16(), 403);
    assert_eq!(site.count("tenancy_admin_sessions").await, 1);
}

impl Site {
    /// The token of a second session, of another operator.
    async fn sign_in_second(&self) -> String {
        use crate::admin_console::auth::totp;
        use crate::admin_console::role::AdminRole;
        use crate::admin_console::{now, sign_in_link};

        let secret = totp::new_secret().expect("a secret");
        let link = self
            .app
            .scope(async || {
                super::add_operator("bob", AdminRole::Viewer, &secret).await;
                sign_in_link("bob").await.expect("a link")
            })
            .await;
        let (url, key) = link.split_once('#').expect("a fragment");
        let code = totp::code_at(&secret, "bob", now());
        let form = [
            ("key", key),
            ("code", code.as_str()),
            ("token", super::TOKEN),
        ];
        let response = self.post(url, &form, None).await;
        let cookie = response.cookie(COOKIE).expect("a cookie");
        self.token(&cookie).await
    }
}

#[laravel::test]
async fn refusals_on_a_link_write_a_bounded_number_of_rows() {
    let site = Site::new().await;
    let (selector, _) = site.link().await;
    let url = format!("{BASE}/sign-in/{selector}");
    for _ in 0..8 {
        let response = site
            .app
            .post(url.as_str())
            .via_proxy()
            .header("origin", "null")
            .await;
        assert_eq!(response.status().as_u16(), 403);
    }
    assert_eq!(site.audited("request.refused", "refused").await, 5);
}
