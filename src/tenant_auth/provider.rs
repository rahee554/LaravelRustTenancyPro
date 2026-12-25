//! `TenancySignInProvider`: the central table, the service and the session guard.

use std::time::Duration;

use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

use super::guard::ImpersonationGuard;
use super::service::SignIns;

// The macro defines an undocumented function; the lint allow keeps `missing_docs` quiet for it.
#[allow(missing_docs)]
mod generated {
    laravel::db::migrations!(pub fn sign_in_migrations = "src/tenant_auth/migrations");
}

/// How long an impersonated session lasts when you do not say.
pub const DEFAULT_SESSION: Duration = Duration::from_secs(60 * 60);

/// The longest an impersonated session may last. A longer request is cut to this.
pub const MAX_SESSION: Duration = Duration::from_secs(8 * 60 * 60);

/// Turns on impersonation and login handoff. Add it after
/// [`TenancyServiceProvider`](crate::TenancyServiceProvider):
///
/// ```ignore
/// providers.add(TenancyServiceProvider::new().with_http(resolver, tenancy));
/// providers.add(TenancySignInProvider::new());
/// ```
///
/// It adds the central table `tenancy_sign_ins` (run the central migrations), registers [`SignIns`],
/// and puts [`ImpersonationGuard`] at the end of the `web` group. It adds no route: those are
/// [`TenantSignIn`](super::TenantSignIn) and [`CentralSignIn`](super::CentralSignIn).
#[derive(Clone, Copy, Debug)]
pub struct TenancySignInProvider {
    session: Duration,
}

impl Default for TenancySignInProvider {
    fn default() -> Self {
        Self {
            session: DEFAULT_SESSION,
        }
    }
}

impl TenancySignInProvider {
    /// The provider, with impersonated sessions of [`DEFAULT_SESSION`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How long an impersonated session lasts at most: from one minute to [`MAX_SESSION`].
    #[must_use]
    pub fn session(mut self, longest: Duration) -> Self {
        self.session = longest.clamp(Duration::from_secs(60), MAX_SESSION);
        self
    }
}

impl ServiceProvider for TenancySignInProvider {
    fn register(&self, app: &mut Registrar) {
        // Central migrations (D-005). Tenant databases get module sets only, never these.
        app.migrations().add(generated::sign_in_migrations());
        app.instance(SignIns::new(self.session));
        app.middleware().web(|group| {
            group.append(ImpersonationGuard);
        });
    }
}
