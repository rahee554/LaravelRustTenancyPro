//! Host, address, scheme, fetch metadata, forwarded headers, tenant context and tenant domains.

use laravel::db::Values;
use laravel::testing::MakesHttpRequests;

use super::{BASE, COOKIE, PEER, Site, ViaProxy as _};
use crate::admin_console::routes::PREFIX;
use crate::admin_console::tests::central;

/// An allowed address that is not the listed proxy.
const DIRECT: [u8; 4] = [10, 0, 0, 6];

/// The tenant list at this scheme and host.
fn tenants_at(origin: &str) -> String {
    format!("{origin}{PREFIX}/tenants")
}

#[laravel::test]
async fn a_wrong_host_and_plain_http_get_nothing() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    for url in [
        // Another host, a tenant-like subdomain, another central domain, a path tenant.
        tenants_at("https://other.test"),
        tenants_at("https://acme.admin.test"),
        tenants_at("https://admin.example.com"),
        format!("https://admin.test/acme{PREFIX}/tenants"),
    ] {
        let status = site.get(&url, Some(&cookie)).await.status().as_u16();
        assert_eq!(status, 404, "{url}");
    }
    // The proxy says it was plain HTTP.
    let plain = site
        .app
        .get(tenants_at("https://admin.test").as_str())
        .with_ip(PEER)
        .header("x-forwarded-for", "10.0.0.9")
        .header("x-forwarded-proto", "http")
        .cookie(COOKIE, &cookie)
        .await;
    assert_eq!(plain.status().as_u16(), 404);
    assert_eq!(
        site.get(&tenants_at("https://admin.test"), Some(&cookie))
            .await
            .status()
            .as_u16(),
        200
    );
}

#[laravel::test]
async fn a_scheme_written_in_the_request_line_is_not_https() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    // The test client sends the absolute form, `https://...`, as any client may.
    for peer in [DIRECT, PEER] {
        let response = site
            .app
            .get(tenants_at("https://admin.test").as_str())
            .with_ip(peer)
            .cookie(COOKIE, &cookie)
            .await;
        assert_eq!(response.status().as_u16(), 404, "{peer:?}");
    }
}

#[laravel::test]
async fn forwarded_headers_from_an_unlisted_peer_change_nothing() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    let forged = [
        ("x-forwarded-for", "10.0.0.5"),
        ("forwarded", "for=10.0.0.5;proto=https;host=admin.test"),
        ("x-real-ip", "10.0.0.5"),
        ("x-forwarded-host", "admin.test"),
        ("x-forwarded-proto", "https"),
    ];
    for (name, value) in forged {
        for (url, peer) in [
            // A stranger claiming an allowed address, another host's request claiming this host,
            // and plain HTTP claiming to be HTTPS.
            (&tenants_at("https://admin.test"), [192, 0, 2, 1]),
            (&tenants_at("https://other.test"), DIRECT),
            (&tenants_at("http://admin.test"), DIRECT),
        ] {
            let response = site
                .app
                .get(url)
                .with_ip(peer)
                .cookie(COOKIE, &cookie)
                .header(name, value)
                .await;
            assert_eq!(response.status().as_u16(), 404, "{name} {url} {peer:?}");
        }
    }
}

#[laravel::test]
async fn same_site_is_refused_except_to_open_the_sign_in_page() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    let (selector, _) = site.link().await;
    let page = format!("{BASE}/sign-in/{selector}");
    let asset = format!("{page}/app.js");
    for from in ["same-site", "cross-site"] {
        let ask = async |url: &str, mode: &str| {
            site.app
                .get(url)
                .via_proxy()
                .cookie(COOKIE, &cookie)
                .header("sec-fetch-site", from)
                .header("sec-fetch-mode", mode)
                .await
                .status()
                .as_u16()
        };
        assert_eq!(
            ask(&tenants_at("https://admin.test"), "navigate").await,
            404,
            "{from}"
        );
        assert_eq!(ask(&asset, "navigate").await, 404, "{from}");
        assert_eq!(ask(&page, "cors").await, 404, "{from}");
        assert_eq!(ask(&page, "navigate").await, 200, "{from}");
    }
}

#[laravel::test]
async fn a_tenant_domain_closes_the_console() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    site.app
        .scope(async || {
            let conn = central();
            let tenant = Values::new().set("id", "acme").set("status", "active");
            conn.table("tenants")
                .insert(tenant)
                .await
                .expect("a tenant");
            let domain = Values::new()
                .set("domain", "admin.test")
                .set("tenant_id", "acme");
            conn.table("domains")
                .insert(domain)
                .await
                .expect("a domain");
        })
        .await;
    assert_eq!(
        site.get(&tenants_at("https://admin.test"), Some(&cookie))
            .await
            .status()
            .as_u16(),
        404
    );
    let link = site
        .app
        .scope(async || crate::admin_console::sign_in_link("alice").await)
        .await;
    assert!(link.is_err());
}
