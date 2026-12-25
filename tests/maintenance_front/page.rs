//! `/maintenance` itself: what it says, and where it leads when maintenance is over.

use std::sync::Arc;

use laravel::http::{Method, Response};
use laravel::testing::MakesHttpRequests;
use laravel_rust_tenancy_pro::backend::BoxFuture;
use laravel_rust_tenancy_pro::middleware::{MaintenancePage, MaintenanceVisit};
use laravel_rust_tenancy_pro::resolver::ResolverKind;

use super::world::{Step, build, leads_to, tenant, world};

const DOMAIN: Step = Step::Package(ResolverKind::Domain);

#[laravel::test]
async fn the_page_says_what_it_is_and_shows_the_message_as_text() {
    let world = world(DOMAIN).await;
    world.start(tenant("acme")).await;
    let page = world.get("acme.test/maintenance").await;
    page.assert_status(503);
    page.assert_header("retry-after", "120");
    page.assert_header("cache-control", "no-store");
    page.assert_header("content-type", "text/html; charset=utf-8");
    assert!(page.headers().get("location").is_none());
    assert!(page.headers().get("set-cookie").is_none());
    let text = page.text();
    for part in [
        "<h1>Maintenance in progress</h1>",
        "Please try again later.",
        "New disks &lt;b&gt;tonight&lt;/b&gt; &amp; &quot;tomorrow&quot;",
        // The tenant's own name, colour and logo, which no other address could serve now.
        "acme &amp; sons",
        "--on-light: #0a6b36",
        "src=\"data:image/png;base64,dGhlIGxvZ28=\"",
        "data-home=\"/\"",
        "prefers-reduced-motion: reduce",
        "prefers-color-scheme: dark",
        "<noscript><meta http-equiv=\"refresh\"",
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }
    assert!(!text.contains("<b>"), "the message is not markup");
    for outside in ["http://", "https://", "@import", "url("] {
        assert!(!text.contains(outside), "{outside}");
    }
    let url = "https://acme.test/maintenance";
    let head = world.app.request(Method::HEAD, url).await;
    head.assert_status(503);
    assert_eq!(world.hits(), 0);
}

/// The policy names the page's own two blocks, so a browser runs nothing else.
#[laravel::test]
async fn the_policy_allows_the_two_blocks_of_the_page_and_nothing_else() {
    let world = world(DOMAIN).await;
    world.start(tenant("acme")).await;
    let page = world.get("acme.test/maintenance").await;
    let policy = page.headers()["content-security-policy"].to_str();
    let policy = policy.expect("text").to_owned();
    assert!(policy.starts_with("default-src 'none';"), "{policy}");
    assert!(!policy.contains("unsafe"), "{policy}");
    let text = page.text();
    let block = |open: &str, close: &str| {
        assert_eq!(text.matches(open).count(), 1, "one {open}");
        let rest = text.split_once(open).expect("the block").1;
        rest.split_once(close).expect("its end").0.to_owned()
    };
    use base64::Engine as _;
    use sha2::Digest as _;
    for (directive, block) in [
        ("style-src", block("<style>", "</style>")),
        ("script-src", block("<script type=\"module\">", "</script>")),
    ] {
        let hash = sha2::Sha256::digest(block.as_bytes());
        let hash = base64::engine::general_purpose::STANDARD.encode(hash);
        assert!(
            policy.contains(&format!("{directive} 'sha256-{hash}';")),
            "{directive}"
        );
    }
}

#[laravel::test]
async fn when_it_is_over_the_page_leads_to_the_first_page() {
    let world = world(DOMAIN).await;
    let never = world.get("acme.test/maintenance").await;
    leads_to(&never, 302, "/", "never in maintenance");
    world.start(tenant("acme")).await;
    world.end(tenant("acme")).await;
    leads_to(&world.get("acme.test/maintenance").await, 302, "/", "over");
    assert_eq!(world.get("acme.test/").await.status().as_u16(), 200);
}

/// Two servers whose caches disagree would send a visitor to and fro without this.
#[laravel::test]
async fn the_page_reads_the_table_anew() {
    let world = world(DOMAIN).await;
    assert_eq!(world.get("acme.test/").await.status().as_u16(), 200);
    world.write(tenant("acme")).await;
    let page = world.get("acme.test/maintenance").await;
    assert_eq!(page.status().as_u16(), 503);
    leads_to(
        &world.get("acme.test/").await,
        302,
        "/maintenance",
        "the cache follows",
    );
}

#[laravel::test]
async fn a_route_of_that_name_is_the_applications_while_there_is_no_maintenance() {
    let world = build(DOMAIN, true, Box::new(|_| {})).await;
    let own = world.get("acme.test/maintenance").await;
    assert_eq!(own.text(), "a handler");
    world.start(tenant("acme")).await;
    let page = world.get("acme.test/maintenance").await;
    assert_eq!(page.status().as_u16(), 503);
    assert!(page.text().contains("Maintenance in progress"));
}

/// Forgets every header and the status, on purpose.
struct Custom;

impl MaintenancePage for Custom {
    fn page<'a>(&'a self, visit: MaintenanceVisit<'a>) -> BoxFuture<'a, Option<Response>> {
        Box::pin(async move {
            (visit.tenant.as_str() == "acme").then(|| {
                let words = format!("ours for {}, then {}", visit.tenant, visit.home);
                Response::new(words).with_header("cache-control", "max-age=60")
            })
        })
    }
}

#[laravel::test]
async fn an_application_may_have_its_own_page() {
    let world = build(
        DOMAIN,
        false,
        Box::new(|app| {
            app.instance_as::<dyn MaintenancePage>(Arc::new(Custom));
        }),
    )
    .await;
    world
        .start(laravel_rust_tenancy_pro::MaintenanceScope::AllTenants)
        .await;
    let page = world.get("acme.test/maintenance").await;
    assert_eq!(page.text(), "ours for acme, then /");
    page.assert_status(503);
    page.assert_header("retry-after", "120");
    page.assert_header("cache-control", "no-store");
    let other = world.get("bolt.test/maintenance").await;
    assert!(other.text().contains("Maintenance in progress"));
}
