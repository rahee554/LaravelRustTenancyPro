//! The console provider in a real application: boot refusal, nothing mounted when off, and the
//! guard on the mounted routes. Each app reads only the variables given here (`replace_env`).

use laravel::Application;
use laravel::config::Env;
use laravel::testing::MakesHttpRequests;

use super::{ConsoleOptions, PREFIX, TenancyConsoleProvider};
use crate::middleware::NOT_FOUND_BODY;

const PAGE: &str = "/_tenancy-pro";
const PING: &str = "/_tenancy-pro/api/ping";

fn app_with(vars: &[(&'static str, &'static str)]) -> Application {
    Application::configure()
        .replace_env(Env::from_iter(vars.iter().copied()))
        .with_providers(|providers| {
            providers.add(TenancyConsoleProvider::new(ConsoleOptions::new()));
        })
        .create()
}

fn mounted() -> Application {
    app_with(&[
        ("APP_ENV", "local"),
        ("TENANCY_PRO_CONSOLE", "true"),
        ("TENANCY_PRO_STRICT_MODE", "false"),
    ])
}

fn has_console_routes(app: &Application) -> bool {
    app.routes()
        .iter()
        .any(|route| route.uri.starts_with(PREFIX))
}

fn assert_canonical_404(response: &laravel::testing::TestResponse, what: &str) {
    response.assert_status(404);
    assert_eq!(response.text().as_bytes(), NOT_FOUND_BODY, "{what}");
    assert_eq!(response.header("cache-control"), Some("no-store"), "{what}");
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
        let app = app_with(&vars);
        let err = app.boot().await.expect_err("a refused console fails boot");
        let message = format!("{err:#}");
        assert!(
            message.contains("TENANCY_PRO_CONSOLE=true is refused"),
            "{message}"
        );
        assert!(message.contains(reason), "{vars:?}: {message}");
        assert!(!has_console_routes(&app), "{vars:?}");
    }
    // A bad console host is refused even where the gate would mount.
    let app = app_with(&[
        ("APP_ENV", "local"),
        ("TENANCY_PRO_CONSOLE", "true"),
        ("TENANCY_PRO_STRICT_MODE", "false"),
        ("TENANCY_PRO_CONSOLE_HOST", "127.0.0.1:8000"),
    ]);
    let err = app.boot().await.expect_err("a bad host fails boot");
    assert!(
        format!("{err:#}").contains("TENANCY_PRO_CONSOLE_HOST"),
        "{err:#}"
    );
}

#[laravel::test]
async fn with_the_flag_off_nothing_is_mounted_in_any_environment() {
    for vars in [
        &[("APP_ENV", "local"), ("TENANCY_PRO_STRICT_MODE", "false")][..],
        &[("APP_ENV", "production")][..],
        &[("APP_ENV", "local"), ("TENANCY_PRO_CONSOLE", "false")][..],
    ] {
        let app = app_with(vars);
        app.boot()
            .await
            .expect("an unrequested console never fails boot");
        assert!(!has_console_routes(&app), "{vars:?}");
        // `localhost` is APP_URL's default host, so `TrustHosts` lets it through in production
        // too and the router answers: no route.
        for uri in [PAGE, PING] {
            app.get(uri)
                .header("host", "localhost")
                .header("x-tenancy-console", "1")
                .await
                .assert_status(404);
        }
    }
}

#[laravel::test(app = mounted)]
async fn loopback_on_the_console_host_reaches_the_console(app: Application) {
    assert!(has_console_routes(&app));
    let page = app.get(PAGE).header("host", "127.0.0.1").await;
    page.assert_status(200);
    assert!(page.text().contains("TenancyPro central console"));
    assert_eq!(page.header("x-frame-options"), Some("DENY"));
    assert_eq!(page.header("cache-control"), Some("no-store"));
    for site in ["none", "same-origin"] {
        app.get(PAGE)
            .header("host", "127.0.0.1:8000")
            .header("sec-fetch-site", site)
            .await
            .assert_status(200);
    }
    let ping = app
        .get(PING)
        .header("host", "127.0.0.1")
        .header("x-tenancy-console", "1")
        .header("sec-fetch-site", "same-origin")
        .await;
    ping.assert_status(200);
    assert!(ping.text().contains("tenancy-pro"));
}

#[laravel::test(app = mounted)]
async fn wrong_host_cross_site_missing_header_or_remote_peer_get_the_canonical_404(
    app: Application,
) {
    for uri in [PAGE, PING] {
        let wrong_host = app
            .get(uri)
            .header("host", "rebind.attacker.test")
            .header("x-tenancy-console", "1")
            .await;
        assert_canonical_404(&wrong_host, "wrong host");
        let localhost = app
            .get(uri)
            .header("host", "localhost")
            .header("x-tenancy-console", "1")
            .await;
        assert_canonical_404(&localhost, "localhost is not the configured host");
        for site in ["cross-site", "same-site"] {
            let cross = app
                .get(uri)
                .header("host", "127.0.0.1")
                .header("x-tenancy-console", "1")
                .header("sec-fetch-site", site)
                .await;
            assert_canonical_404(&cross, site);
        }
        let remote = app
            .get(uri)
            .header("host", "127.0.0.1")
            .header("x-tenancy-console", "1")
            .with_ip([10, 0, 0, 1])
            .await;
        assert_canonical_404(&remote, "remote peer");
        // `X-Forwarded-For` from an untrusted peer is stripped by the framework; `X-Real-IP`
        // from a local reverse proxy is not, and refuses.
        let proxied = app
            .get(uri)
            .header("host", "127.0.0.1")
            .header("x-tenancy-console", "1")
            .header("x-real-ip", "203.0.113.7")
            .await;
        assert_canonical_404(&proxied, "x-real-ip");
    }
    for header in [None, Some("0")] {
        let mut request = app.get(PING).header("host", "127.0.0.1");
        if let Some(value) = header {
            request = request.header("x-tenancy-console", value);
        }
        assert_canonical_404(&request.await, "missing console header");
    }
}

#[laravel::test]
async fn the_testing_environment_and_a_custom_host_mount_too() {
    let app = app_with(&[
        ("APP_ENV", "testing"),
        ("TENANCY_PRO_CONSOLE", "true"),
        ("TENANCY_PRO_STRICT_MODE", "false"),
        ("TENANCY_PRO_CONSOLE_HOST", "console.test"),
    ]);
    app.boot().await.expect("testing may mount the console");
    app.get(PAGE)
        .header("host", "Console.Test")
        .await
        .assert_status(200);
    assert_canonical_404(
        &app.get(PAGE).header("host", "127.0.0.1").await,
        "default host",
    );
}
