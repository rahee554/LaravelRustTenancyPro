//! Whether the test page is there: the environment's switches, and which providers the application
//! added. Read by the provider, by the Admin Console at boot and by the tenant middleware.

use laravel::config::Config;

use super::gate::{self, Decision};
use super::options::ConsoleConfig;
use crate::admin_console::{AdminSettings, OwnAdmin};
use crate::config::TenancyConfig;
use crate::provider::OwnTenancy;

/// In the configuration when the application added `TenancyConsoleProvider`.
#[derive(Clone, Copy, Debug)]
pub(super) struct TestPage {
    pub(super) demo: bool,
}

/// Whether the console has the test page in an application with this configuration.
pub(crate) fn mounted(config: &Config) -> bool {
    config.get::<TestPage>().is_some()
        && switches(config) == Decision::Mount
        && provider_problem(config).is_none()
}

/// What the command `tenancy:demo-link` finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DemoPage {
    /// The test page of the demo is there, in the demo's own console.
    On,
    /// It may be turned on here, by settings.
    Off,
    /// It cannot be here, and the command does nothing.
    Refused(&'static str),
}

/// Whether this application has the demo's test page. An application with a console of its own
/// never does: the demo's operator must not be made there.
pub(crate) fn demo_page(config: &Config) -> DemoPage {
    if !gate::ALLOWED_ENVS.contains(&config.app.env.as_str()) {
        return DemoPage::Refused("the demo is for development only; nothing was done");
    }
    if !config.get::<TestPage>().is_some_and(|page| page.demo) {
        return DemoPage::Refused("this application does not use the demo; nothing was done");
    }
    match provider_problem(config) {
        Some(reason) => DemoPage::Refused(reason),
        None if mounted(config) => DemoPage::On,
        None => DemoPage::Off,
    }
}

/// Why the console shows no test page to this owner, and what turns it on.
pub(crate) fn why_not_shown(config: &Config) -> &'static str {
    if mounted(config) {
        "The test page answers only a browser on the server itself, with no proxy in between."
    } else if !gate::ALLOWED_ENVS.contains(&config.app.env.as_str()) {
        "The test page is off, and it can be turned on only where `APP_ENV` is `local` or `testing`."
    } else if config.get::<TestPage>().is_none() {
        "The test page is off: add `TenancyConsoleProvider` after your other providers, set \
         `TENANCY_PRO_CONSOLE=true` and `TENANCY_PRO_STRICT_MODE=false` in `.env`, and restart the \
         server."
    } else {
        "The test page is off: set `TENANCY_PRO_CONSOLE=true` and `TENANCY_PRO_STRICT_MODE=false` \
         in `.env`, and restart the server."
    }
}

/// The answer of the environment's switches, with a bad API prefix folded into `Refuse`. A missing
/// tenancy section counts as strict mode, so the page fails closed. Asked for while the Admin
/// Console is off, there is nowhere to show it: `Off`.
pub(super) fn switches(config: &Config) -> Decision {
    let console = config.get::<ConsoleConfig>();
    let flag = console.is_some_and(|console| console.enabled);
    let strict = config
        .get::<TenancyConfig>()
        .is_none_or(|tenancy| tenancy.strict_mode);
    let signed_in_only = config
        .get::<AdminSettings>()
        .is_some_and(|admin| admin.enabled);
    match gate::decide(Some(config.app.env.as_str()), flag, strict) {
        Decision::Mount => match console.and_then(ConsoleConfig::problem) {
            Some(problem) => Decision::Refuse(problem),
            None if signed_in_only => Decision::Mount,
            None => Decision::Off,
        },
        other => other,
    }
}

/// Why the providers the application added cannot give a test page, if they cannot.
pub(super) fn provider_problem(config: &Config) -> Option<&'static str> {
    let demo = config.get::<TestPage>().is_some_and(|page| page.demo);
    let own_admin = config.get::<OwnAdmin>().is_some();
    if demo && config.get::<OwnTenancy>().is_some() {
        return Some(
            "TenancyConsoleProvider::demo() brings its own TenancyServiceProvider and tenants; \
             use TenancyConsoleProvider::new(..) in an application that has its own",
        );
    }
    if demo && own_admin {
        return Some(
            "TenancyConsoleProvider::demo() brings its own TenancyAdminProvider; use \
             TenancyConsoleProvider::new(..) in an application that has its own",
        );
    }
    (!demo && !own_admin).then_some(
        "TenancyConsoleProvider::new(..) needs TenancyAdminProvider: the test page is part of the \
         admin console, and only a signed-in owner may run a test",
    )
}
