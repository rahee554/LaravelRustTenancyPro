//! Every address of the test page, asked by everybody who may not use it. The addresses come from
//! the console's route table, so a new one is covered without being named here.

use laravel::http::Method;
use laravel::testing::{MakesHttpRequests, TestRequest};

use super::site::{COOKIE, HOST, Site, Visitor, shape};
use crate::admin_console::test_page_addresses;
use crate::central_console::PREFIX;

const METHODS: [Method; 7] = [
    Method::GET,
    Method::HEAD,
    Method::POST,
    Method::PUT,
    Method::PATCH,
    Method::DELETE,
    Method::OPTIONS,
];

/// The address without the prefix, for [`Visitor::request`].
fn below(uri: &str) -> &str {
    uri.strip_prefix(PREFIX).expect("below the prefix")
}

/// The page says why there is no test page, and is not the test page.
fn explains(page: &str, words: &str) {
    assert!(page.contains(words), "{page}");
    assert!(!page.contains("data-tests") && !page.contains("/tests/"));
}

fn uris(method: &Method) -> Vec<String> {
    let of_method = test_page_addresses().into_iter();
    of_method
        .filter(|(own, _)| own == method)
        .map(|(_, uri)| uri)
        .collect()
}

/// Nothing ran and nothing was written about a test.
async fn nothing_started(site: &Site, what: &str) {
    assert_eq!(site.runs().await, 0, "{what}");
    assert_eq!(site.audited().await, Vec::new(), "{what}");
}

/// Asks every address in every method, as the page itself would, and compares each answer with the
/// one for a page that nobody has. `dress` makes the request what the case is about.
pub(super) async fn walk(
    site: &Site,
    host: &str,
    who: Option<&Visitor>,
    what: &str,
    dress: impl Fn(TestRequest) -> TestRequest,
) {
    compare(site, host, who, what, dress, true).await;
}

/// The same without the page's own address, where an owner reads why there is no test page.
async fn walk_below(
    site: &Site,
    who: &Visitor,
    what: &str,
    dress: impl Fn(TestRequest) -> TestRequest,
) {
    compare(site, HOST, Some(who), what, dress, false).await;
}

async fn compare(
    site: &Site,
    host: &str,
    who: Option<&Visitor>,
    what: &str,
    dress: impl Fn(TestRequest) -> TestRequest,
    page_too: bool,
) {
    let addresses = test_page_addresses().into_iter();
    let addresses: Vec<String> = addresses
        .map(|(_, uri)| uri)
        .filter(|uri| page_too || below(uri) != "/tests")
        .collect();
    assert!(addresses.len() > 20);
    for uri in addresses {
        for method in METHODS {
            let ask = |url: String| {
                let mut request = site
                    .app
                    .request(method.clone(), url.as_str())
                    .header("origin", host);
                if let Some(who) = who {
                    request = request.cookie(COOKIE, &who.cookie);
                    if method == Method::POST {
                        request = request.form([("csrf", who.csrf.as_str())]);
                    }
                }
                dress(request)
            };
            let here = ask(format!("{host}{uri}")).await;
            let unknown = ask(format!("{host}/no-such-page")).await;
            assert_eq!(shape(&here), shape(&unknown), "{what}: {method} {uri}");
        }
    }
}

#[laravel::test]
async fn without_a_session_every_address_is_an_unknown_page() {
    let site = Site::new("nobody").await;
    walk(&site, HOST, None, "no session", |request| request).await;
    let made_up = Visitor {
        cookie: "a".repeat(64),
        csrf: "a".repeat(64),
    };
    walk(&site, HOST, Some(&made_up), "made-up session", |r| r).await;
    let owner = site.sign_in("olivia", "owner").await;
    owner.post(&site, "/sign-out").await.assert_status(200);
    walk(&site, HOST, Some(&owner), "signed out", |r| r).await;
    nothing_started(&site, "no session").await;
}

#[laravel::test]
async fn a_signed_in_owner_elsewhere_gets_an_unknown_page() {
    let site = Site::new("elsewhere").await;
    let owner = site.sign_in("olivia", "owner").await;
    let who = Some(&owner);
    for host in ["http://127.0.0.1", "http://rebind.attacker.test"] {
        walk(&site, host, who, host, |r| r).await;
    }
    walk(&site, HOST, who, "remote", |r| r.with_ip([10, 0, 0, 1])).await;
    let proxied = |r: TestRequest| r.header("x-real-ip", "203.0.113.7");
    // No proxy is listed, so the console itself does not answer either.
    walk(&site, HOST, who, "proxied", proxied).await;
    for other in ["cross-site", "same-site"] {
        walk(&site, HOST, who, other, |r| {
            r.header("sec-fetch-site", other)
        })
        .await;
    }
    nothing_started(&site, "elsewhere").await;
    // The same session is good for the page itself.
    owner.get(&site, "/tests").await.assert_status(200);
}

#[laravel::test]
async fn with_the_switch_off_the_link_leads_to_one_sentence_and_nothing_else_is_there() {
    let site = Site::with("switched-off", &[("TENANCY_PRO_CONSOLE", "false")]).await;
    let owner = site.sign_in("olivia", "owner").await;
    walk_below(&site, &owner, "switched off", |r| r).await;
    let tenants = owner.get(&site, "/tenants").await;
    let link = format!("{PREFIX}/tests\"");
    assert!(tenants.text().contains(&link), "the owner's link stays");
    let page = owner.get(&site, "/tests").await;
    page.assert_status(200);
    explains(&page.text(), "TENANCY_PRO_CONSOLE=true");
    walk(&site, HOST, None, "switched off, no session", |r| r).await;
    let vera = site.sign_in("vera", "viewer").await;
    vera.get(&site, "/tests").await.assert_status(403);
    nothing_started(&site, "switched off").await;
}

#[laravel::test]
async fn a_viewer_and_an_operator_are_refused_and_have_no_link() {
    let site = Site::new("roles").await;
    for (name, role) in [("vera", "viewer"), ("otto", "operator")] {
        let visitor = site.sign_in(name, role).await;
        for (method, uri) in test_page_addresses() {
            let reply = visitor.request(&site, method.as_str(), below(&uri)).await;
            assert_eq!(reply.status().as_u16(), 403, "{role}: {method} {uri}");
        }
        let tenants = visitor.get(&site, "/tenants").await;
        assert!(!tenants.text().contains("/tests"), "{role}");
    }
    nothing_started(&site, "roles").await;
}

#[laravel::test]
async fn a_change_without_the_token_or_from_another_origin_is_refused() {
    let site = Site::new("csrf").await;
    let owner = site.sign_in("olivia", "owner").await;
    let other = site.sign_in("oscar", "owner").await;
    let own = Some(owner.csrf.as_str());
    let cases = [
        (Some(HOST), None),
        (Some(HOST), Some("")),
        (Some(HOST), Some(other.csrf.as_str())),
        (None, own),
        (Some("null"), own),
        (Some("https://localhost:1"), own),
        (Some("http://localhost"), own),
        (Some("http://tenant1.localhost"), own),
    ];
    for uri in uris(&Method::POST) {
        for (origin, token) in cases {
            let mut request = site
                .app
                .post(format!("{HOST}{uri}"))
                .cookie(COOKIE, &owner.cookie);
            if let Some(origin) = origin {
                request = request.header("origin", origin);
            }
            if let Some(token) = token {
                request = request.form([("csrf", token)]);
            }
            let reply = request.await;
            assert_eq!(reply.status().as_u16(), 403, "{uri} {origin:?}");
        }
        // The token in the address or in a header is no token.
        let url = format!("{HOST}{uri}?csrf={}", owner.csrf);
        let request = site.app.post(url).cookie(COOKIE, &owner.cookie);
        let reply = request
            .header("origin", HOST)
            .header("x-csrf-token", &owner.csrf)
            .await;
        assert_eq!(reply.status().as_u16(), 403, "{uri}");
    }
    nothing_started(&site, "csrf").await;
}

#[laravel::test]
async fn no_get_starts_anything_even_for_an_owner() {
    let site = Site::new("reads").await;
    let owner = site.sign_in("olivia", "owner").await;
    for (method, uri) in test_page_addresses() {
        // Also with everything a start would need in the address.
        let asked = format!(
            "{}?feature=isolation&tenant=tenant1&scope=all&action=backup&id=1",
            below(&uri)
        );
        let status = owner.get(&site, &asked).await.status().as_u16();
        if method == Method::POST {
            assert_eq!(status, 404, "{uri}");
        } else {
            assert!(matches!(status, 200 | 404), "{uri}: {status}");
        }
    }
    nothing_started(&site, "reads").await;
    // The same start as a `POST` does run, so the counters above mean something.
    owner.start(&site, "workers").await;
    assert_eq!(site.runs().await, 1);
}

#[laravel::test]
async fn every_start_is_written_down_first() {
    let site = Site::new("audit").await;
    let owner = site.sign_in("olivia", "owner").await;
    owner.start(&site, "workers?scope=all").await;
    let rows = site.audited().await;
    let target = "workers all".to_owned();
    let row = |outcome: &str| ("tests.start".to_owned(), target.clone(), outcome.to_owned());
    assert_eq!(rows, vec![row("started"), row("done")]);

    site.central("DROP TABLE tenancy_admin_audit").await;
    for uri in uris(&Method::POST) {
        let reply = owner.post(&site, below(&uri)).await;
        assert_eq!(reply.status().as_u16(), 500, "{uri}");
    }
    assert_eq!(site.runs().await, 1);
}
