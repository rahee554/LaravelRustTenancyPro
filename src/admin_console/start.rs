//! What boot decides: the central domain the console answers on and its token, on top of the
//! settings checks of [`gate`].

use std::sync::{Arc, OnceLock};

use super::gate::{self, Decision, Mount};
use super::settings::AdminSettings;
use super::token;
use crate::domain::{CentralDomains, Domain};
use crate::secret::Secret;

/// A console that is on: its checked settings and its key.
#[derive(Clone, Debug)]
pub(crate) struct Armed {
    pub(crate) mount: Mount,
    /// `TENANCY_PRO_ADMIN_TOKEN`.
    pub(crate) key: Secret,
    /// Whether the test page is part of it (`crate::central_console`). The provider says so.
    pub(crate) tests: bool,
    /// The application's central domains, which no tenant may take.
    pub(crate) central: CentralDomains,
}

/// Set at boot, read by the middleware and the commands. Registered in the container.
#[derive(Clone, Debug, Default)]
pub(crate) struct Switch(pub(crate) Arc<OnceLock<Armed>>);

/// What the provider does with the console.
#[derive(Debug)]
pub(crate) enum Start {
    Off,
    On(Box<Armed>),
    /// Boot fails with this reason.
    Refuse(String),
}

/// Decides whether the console starts. It answers only on a central domain.
pub(crate) fn start(
    settings: &AdminSettings,
    env_name: Option<&str>,
    app_key_works: bool,
    central: &CentralDomains,
) -> Start {
    if !settings.enabled {
        return Start::Off;
    }
    let refuse =
        |reason: &str| Start::Refuse(format!("TENANCY_PRO_ADMIN=true is refused: {reason}"));
    if central.is_empty() {
        return refuse(
            "the admin console answers only on a central domain and the application gave none: \
             call TenancyAdminProvider::with_central_domains",
        );
    }
    let mut settings = settings.clone();
    if settings.host.is_empty() {
        let mut domains = central.iter();
        match (domains.next(), domains.next()) {
            (Some(only), None) => settings.host = only.as_str().to_owned(),
            _ => {
                return refuse(
                    "TENANCY_PRO_ADMIN_HOST is required when there are several central domains",
                );
            }
        }
    }
    let mount = match gate::decide(&settings, env_name, app_key_works) {
        Decision::Off => return Start::Off,
        Decision::Refuse(reason) => return Start::Refuse(reason),
        Decision::Mount(mount) => *mount,
    };
    let listed = Domain::parse(&mount.host).is_ok_and(|host| central.is_central(&host));
    let developing = matches!(env_name, Some("local" | "testing"));
    if !listed && !(mount.loopback && developing) {
        return refuse(
            "TENANCY_PRO_ADMIN_HOST must be exactly one of the central domains (a loopback host \
             that is not listed is accepted only with APP_ENV local or testing)",
        );
    }
    if let Err(reason) = token::check(&settings.token) {
        return refuse(reason);
    }
    Start::On(Box::new(Armed {
        mount,
        key: settings.token.secret().clone(),
        tests: false,
        central: central.clone(),
    }))
}

#[cfg(test)]
#[path = "start_tests.rs"]
mod tests;
