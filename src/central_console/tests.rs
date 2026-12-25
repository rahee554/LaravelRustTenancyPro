//! The test page in a real application: boot refusals, nothing there when off, and who gets in.
//! Each application reads only the variables given here (`replace_env`).

mod client;
mod demo;
mod demo_link;
mod refusals;
mod session;
mod site;
mod walk;

use laravel::Application;
use laravel::config::Env;
use laravel::testing::MakesHttpRequests;

use super::{ConsoleOptions, PREFIX, TenancyConsoleProvider};
use crate::{CentralDomains, TenancyAdminProvider};
use site::{APP_KEY, HOST, Site, TOKEN};

const ON: [(&str, &str); 3] = [
    ("APP_ENV", "local"),
    ("TENANCY_PRO_CONSOLE", "true"),
    ("TENANCY_PRO_STRICT_MODE", "false"),
];

/// The switches of an admin console that would start.
const ADMIN: [(&str, &str); 4] = [
    ("APP_KEY", APP_KEY),
    ("TENANCY_PRO_ADMIN", "true"),
    ("TENANCY_PRO_ADMIN_TOKEN", TOKEN),
    ("TENANCY_PRO_ADMIN_SECOND_FACTOR", "false"),
];

/// Both console providers and nothing else: no database is opened.
fn app_with(vars: &[(&'static str, &'static str)]) -> Application {
    Application::configure()
        .replace_env(Env::from_iter(vars.iter().copied()))
        .with_providers(|providers| {
            let central = CentralDomains::parse(["localhost"]).expect("a domain");
            providers.add(TenancyAdminProvider::new().with_central_domains(central));
            providers.add(TenancyConsoleProvider::new(ConsoleOptions::new()));
        })
        .create()
}

/// The console adds no route; the probes are the page's only ones.
fn has_console_routes(app: &Application) -> bool {
    app.routes()
        .iter()
        .any(|route| route.uri.contains(PREFIX) || route.uri.contains("_tenancy-pro"))
}

#[laravel::test]
async fn the_flag_in_a_disallowed_environment_fails_boot_with_the_reason() {
    let refusals: [(&[(&'static str, &'static str)], &str); 6] = [
        (&[("APP_ENV", "production")], "\"production\""),
        (&[("APP_ENV", "staging")], "\"staging\""),
        (&[("APP_ENV", "Production")], "\"Production\""),
        (&[("APP_ENV", "preview")], "\"preview\""),
        // Unset: the framework's default is production.
        (&[], "\"production\""),
        (&[("APP_ENV", "local")], "TENANCY_PRO_STRICT_MODE=true"),
    ];
    for (vars, reason) in refusals {
        let mut vars = vars.to_vec();
        vars.push(("TENANCY_PRO_CONSOLE", "true"));
        // The admin console being on changes nothing about it. Outside `local` and `testing` that
        // needs an allow list, so that the test page's refusal is the one that is seen.
        for admin in [false, true] {
            let mut vars = vars.clone();
            if admin {
                vars.extend(ADMIN);
                vars.retain(|(name, _)| *name != "TENANCY_PRO_ADMIN_SECOND_FACTOR");
                vars.push(("TENANCY_PRO_ADMIN_ALLOW_IPS", "10.0.0.9"));
                vars.push(("TENANCY_PRO_ADMIN_HOST", "localhost"));
            }
            let app = app_with(&vars);
            let err = app.boot().await.expect_err("a refused page fails boot");
            let message = format!("{err:#}");
            assert!(
                message.contains("TENANCY_PRO_CONSOLE=true is refused"),
                "{message}"
            );
            assert!(message.contains(reason), "{vars:?}: {message}");
            assert!(!has_console_routes(&app), "{vars:?}");
        }
    }
}

/// The page's host is the admin console's, which refuses the same bad values.
#[laravel::test]
async fn a_bad_host_or_api_prefix_is_refused_even_where_the_gate_would_mount() {
    for host in [
        "127.0.0.1:8000",
        "*",
        ".test",
        "test.",
        "a b",
        "[]",
        "[::1",
        "evil.test/",
    ] {
        let mut vars = [&ON[..], &ADMIN[..]].concat();
        vars.push(("TENANCY_PRO_ADMIN_HOST", host));
        let err = app_with(&vars).boot().await.expect_err("a bad host");
        let message = format!("{err:#}");
        assert!(message.contains("TENANCY_PRO_ADMIN_HOST"), "{message}");
    }
    let mut vars = [&ON[..], &ADMIN[..]].concat();
    vars.push(("TENANCY_PRO_CONSOLE_API_PREFIX", "api\"x"));
    let err = app_with(&vars).boot().await.expect_err("a bad prefix");
    let message = format!("{err:#}");
    assert!(
        message.contains("TENANCY_PRO_CONSOLE_API_PREFIX"),
        "{message}"
    );
}

#[laravel::test]
async fn with_the_flag_off_nothing_is_there_in_any_environment() {
    for vars in [
        &[("APP_ENV", "local"), ("TENANCY_PRO_STRICT_MODE", "false")][..],
        &[("APP_ENV", "production")][..],
        &[("APP_ENV", "local"), ("TENANCY_PRO_CONSOLE", "false")][..],
        // Asked for, but without the console there is nowhere to show it.
        &ON[..],
    ] {
        let app = app_with(vars);
        app.boot()
            .await
            .expect("a page that is not there never fails boot");
        assert!(!has_console_routes(&app), "{vars:?}");
        for (_, uri) in crate::admin_console::test_page_addresses() {
            app.get(format!("{HOST}{uri}")).await.assert_status(404);
        }
    }
}

#[laravel::test]
async fn an_owner_on_this_machine_reaches_the_page_in_the_consoles_frame() {
    let site = Site::new("page").await;
    let owner = site.sign_in("olivia", "owner").await;
    let page = owner.get(&site, "/tests").await;
    page.assert_status(200);
    let text = page.text();
    assert!(text.contains("TenancyPro <span>test console</span>"));
    assert!(text.contains("Tenancy admin") && text.contains("Sign out"));
    let link = format!("<a href=\"{PREFIX}/tests\" aria-current=\"page\">Tests</a>");
    assert!(text.contains(&link), "{text}");
    assert!(text.contains(&format!("data-csrf=\"{}\"", owner.csrf)));
    assert_eq!(page.header("x-frame-options"), Some("DENY"));
    assert_eq!(page.header("cache-control"), Some("no-store"));
    let policy = page.header("content-security-policy").expect("a policy");
    assert!(policy.contains("script-src 'self'; style-src 'self';"));
    assert!(!policy.contains("unsafe") && !policy.contains("data:"));
    // The console's other pages link to it.
    let tenants = owner.get(&site, "/tenants").await;
    assert!(
        tenants
            .text()
            .contains(&format!("{PREFIX}/tests\">Tests</a>"))
    );
    for fetch in ["none", "same-origin"] {
        owner
            .request(&site, "GET", "/tests")
            .header("sec-fetch-site", fetch)
            .await
            .assert_status(200);
    }
    let ping = owner.get(&site, "/tests/api/ping").await;
    ping.assert_status(200);
    assert!(ping.text().contains("tenancy-pro"));
    let script = owner.get(&site, "/tests/assets/core.js").await;
    script.assert_status(200);
    assert_eq!(
        script.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(script.header("x-content-type-options"), Some("nosniff"));
}

#[laravel::test]
async fn the_testing_environment_may_have_the_page_too() {
    let site = Site::with("testing", &[("APP_ENV", "testing")]).await;
    let owner = site.sign_in("olivia", "owner").await;
    owner.get(&site, "/tests").await.assert_status(200);
}

/// The console answers before the application's routes, so none can take its place; without a
/// session the application's own answer stands.
#[laravel::test]
async fn an_application_route_below_the_prefix_does_not_shadow_the_page() {
    let site = Site::build("shadow", &[], true).await;
    let own = site.app.get(format!("{HOST}{PREFIX}/tests")).await;
    assert_eq!(own.text(), "the application's own page");
    let other = site.app.get(format!("{HOST}{PREFIX}/anything")).await;
    assert_eq!(other.text(), "the application's own fallback");
    let owner = site.sign_in("olivia", "owner").await;
    let page = owner.get(&site, "/tests").await;
    assert!(page.text().contains("test console"), "{}", page.text());
}
