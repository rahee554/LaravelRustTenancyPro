//! `TenancyConsoleProvider`: decides the gate in `register`, mounts the guarded routes, and fails
//! boot with the reason when the console is refused.

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::http::Response;

use super::gate::{self, Decision};
use super::guard::{CONSOLE_HEADER, ConsoleGuard, GuardKind};
use super::options::{ConsoleConfig, ConsoleOptions, PREFIX};
use crate::config::TenancyConfig;

/// The console page, compiled into the binary and served only through the guard.
const PAGE: &str = include_str!("../../resources/central-console/index.html");

/// Response headers of the console page and API: never cached, framed or sniffed, and the page
/// may load nothing from anywhere.
const SECURITY_HEADERS: [(&str, &str); 5] = [
    ("Cache-Control", "no-store"),
    ("X-Content-Type-Options", "nosniff"),
    ("X-Frame-Options", "DENY"),
    ("Referrer-Policy", "no-referrer"),
    (
        "Content-Security-Policy",
        "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    ),
];

/// Mounts the central test console (ADR-0011). Add it after `TenancyServiceProvider`:
///
/// ```ignore
/// providers.add(TenancyServiceProvider::new());
/// providers.add(TenancyConsoleProvider::new(ConsoleOptions::new()));
/// ```
///
/// With `TENANCY_PRO_CONSOLE` unset or `false` it mounts nothing. With it `true`, the console
/// mounts only when `APP_ENV` is exactly `local` or `testing` and strict mode is off; otherwise
/// boot fails with the reason.
#[derive(Clone, Debug, Default)]
pub struct TenancyConsoleProvider {
    #[allow(dead_code)] // Phase 2 reads the directory and fixtures from here.
    options: ConsoleOptions,
}

impl TenancyConsoleProvider {
    /// A console provider with these options.
    pub fn new(options: ConsoleOptions) -> Self {
        Self { options }
    }
}

/// The gate's answer for the final configuration, with the host check folded into `Mount`.
/// A missing tenancy section counts as strict mode, so the console fails closed.
fn decision(config: &Config) -> Decision {
    let console = config.get::<ConsoleConfig>();
    let flag = console.is_some_and(|console| console.enabled);
    let strict = config
        .get::<TenancyConfig>()
        .is_none_or(|tenancy| tenancy.strict_mode);
    match gate::decide(Some(config.app.env.as_str()), flag, strict) {
        Decision::Mount => match console.and_then(ConsoleConfig::host_problem) {
            Some(problem) => Decision::Refuse(problem),
            None => Decision::Mount,
        },
        other => other,
    }
}

impl ServiceProvider for TenancyConsoleProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        // Reads `ConsoleConfig` (and this crate's other sections) even when the application did
        // not add `TenancyServiceProvider` first. The application's config files run later.
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        if decision(app.config()) != Decision::Mount {
            return;
        }
        let host = app.config().section::<ConsoleConfig>().host.clone();
        let page_guard = ConsoleGuard::new(&host, GuardKind::Page);
        let api_guard = ConsoleGuard::new(&host, GuardKind::Api);
        app.routing().routes(move |route| {
            route.prefix(PREFIX).middleware(page_guard).group(|route| {
                route.get("/", page);
            });
            route.prefix(PREFIX).middleware(api_guard).group(|route| {
                route.get("/api/ping", ping);
            });
        });
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        match decision(app.config()) {
            Decision::Refuse(reason) => Err(laravel::Error::msg(reason)),
            Decision::Off | Decision::Mount => Ok(()),
        }
    }
}

fn secured(response: Response) -> Response {
    response.with_headers(SECURITY_HEADERS)
}

async fn page() -> Response {
    secured(Response::new(PAGE).with_header("content-type", "text/html; charset=utf-8"))
}

async fn ping() -> Response {
    let body = format!("{{\"console\":\"tenancy-pro\",\"header\":\"{CONSOLE_HEADER}\"}}");
    secured(Response::new(body).with_header("content-type", "application/json"))
}
