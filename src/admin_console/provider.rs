//! `TenancyAdminProvider`: the console's tables, commands and front middleware, and the boot gate
//! that fails the start when the console is asked for with unsafe settings.

use std::fmt;
use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::event::Event;
use laravel::foundation::ServiceProvider;

use super::commands;
use super::directory::{AdminDirectory, DatabaseDirectory};
use super::front::AdminFront;
#[cfg(all(test, feature = "sqlite"))]
use super::gate::Mount;
use super::notices::ConsoleNotices;
use super::settings::AdminSettings;
use super::start::{Start, Switch, start};
use super::store::{deletions, suspensions};
use crate::domain::CentralDomains;
use crate::lifecycle::{
    TenantActivated, TenantCreated, TenantDropped, TenantEvent, TenantSuspended,
};
use crate::middleware::SuspensionNotice;

// The macro defines an undocumented function; the lint allow keeps `missing_docs` quiet for it.
#[allow(missing_docs)]
mod generated {
    laravel::db::migrations!(pub fn admin_migrations = "src/admin_console/migrations");
}

/// The console's tables, for a demo that keeps them in its own registry.
#[cfg(feature = "central-console")]
pub(crate) fn admin_migrations() -> laravel::db::Migrations {
    generated::admin_migrations()
}

/// In the configuration when the application added its own [`TenancyAdminProvider`], which the test
/// page needs and the demo refuses to run beside.
#[cfg(feature = "central-console")]
#[derive(Clone, Copy, Debug)]
pub(crate) struct OwnAdmin;

/// Adds the Admin Console (ADR-0013).
///
/// ```ignore
/// providers.add(TenancyAdminProvider::new().with_central_domains(central_domains));
/// ```
///
/// The console is off unless `TENANCY_PRO_ADMIN=true`, and boot fails when it is on with unsafe
/// settings. It answers only on one of the application's central domains. Its central tables and commands are added whether it is on or off, so an operator can
/// be set up before it is switched on.
#[derive(Clone, Default)]
pub struct TenancyAdminProvider {
    /// Set at boot when the console is on. Shared with the middleware and the commands.
    switch: Switch,
    /// The application's central domains.
    central: CentralDomains,
    /// The application's own operators; the console's table when `None`.
    directory: Option<Arc<dyn AdminDirectory>>,
    /// Set by the demo, which makes the console's tables itself.
    no_migrations: bool,
}

impl fmt::Debug for TenancyAdminProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenancyAdminProvider")
            .field("switch", &self.switch)
            .field("central", &self.central)
            .field("own_directory", &self.directory.is_some())
            .finish()
    }
}

impl TenancyAdminProvider {
    /// The provider.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The domains that serve the central application. Required while the console is on: it
    /// answers on one of them and on no tenant's host.
    #[must_use]
    pub fn with_central_domains(mut self, domains: CentralDomains) -> Self {
        self.central = domains;
        self
    }

    /// Takes operators and their roles from the application instead of the console's table. The
    /// one-time code secrets stay in the console's tables, under the same names.
    #[must_use]
    pub fn with_directory(mut self, directory: impl AdminDirectory + 'static) -> Self {
        self.directory = Some(Arc::new(directory));
        self
    }

    /// Leaves the console's tables out of the application's migrations.
    #[cfg(feature = "central-console")]
    #[must_use]
    pub(crate) const fn without_migrations(mut self) -> Self {
        self.no_migrations = true;
        self
    }

    /// The checked settings of a mounted console; `None` while off or before boot.
    #[cfg(all(test, feature = "sqlite"))]
    pub(crate) fn mount(&self) -> Option<&Mount> {
        self.switch.0.get().map(|armed| &armed.mount)
    }
}

/// Removes the stored reason of a tenant whose status changed.
async fn forget_reason<E: TenantEvent>(event: Event<E>) -> laravel::Result<()> {
    suspensions::clear(&super::central()?, event.tenant_key()).await
}

/// Removes the stored reason of a deletion that was carried out, or ended by activating.
async fn forget_deletion<E: TenantEvent>(event: Event<E>) -> laravel::Result<()> {
    deletions::clear(&super::central()?, event.tenant_key()).await
}

/// Whether the test page is part of the console.
#[cfg(feature = "central-console")]
fn has_test_page(config: &Config) -> bool {
    crate::central_console::mounted(config)
}

#[cfg(not(feature = "central-console"))]
const fn has_test_page(_: &Config) -> bool {
    false
}

/// The owner's choice for new tenants, however they were created.
async fn default_homepage(event: Event<TenantCreated>) -> laravel::Result<()> {
    super::homepage::apply_default(&super::central()?, event.tenant_key()).await
}

impl ServiceProvider for TenancyAdminProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
        // Only a provider the application added gets here: the demo calls the other two hooks.
        #[cfg(feature = "central-console")]
        config.set(OwnAdmin);
    }

    fn register(&self, app: &mut Registrar) {
        // Central migrations (D-005). Tenant databases get module sets only, never these.
        if !self.no_migrations {
            app.migrations().add(generated::admin_migrations());
        }
        let directory: Arc<dyn AdminDirectory> = self
            .directory
            .clone()
            .unwrap_or_else(|| Arc::new(DatabaseDirectory));
        app.instance_as::<dyn AdminDirectory>(directory);
        app.instance(self.switch.clone());
        // Kept with the console off too: a suspension made while it was on still shows.
        app.instance_as::<dyn SuspensionNotice>(Arc::new(ConsoleNotices::default()));
        // A reason belongs to one suspension: a later one, made by command, must not show it.
        app.events()
            .listen(forget_reason::<TenantActivated>)
            .listen(forget_reason::<TenantSuspended>)
            .listen(forget_reason::<TenantDropped>)
            .listen(forget_deletion::<TenantActivated>)
            .listen(forget_deletion::<TenantDropped>)
            .listen(default_homepage);
        commands::register(app);
        app.events()
            .listen(crate::admin_console::sizes::forget_dropped::<TenantDropped>);
        // With the console off nothing is added to the request pipeline at all.
        let on = app
            .config()
            .get::<AdminSettings>()
            .is_some_and(|settings| settings.enabled);
        if on {
            app.middleware()
                .append(AdminFront::new(self.switch.clone()));
        }
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let config = app.config();
        let settings = config.get::<AdminSettings>().cloned().unwrap_or_default();
        // Only a console that is asked for needs a key.
        let key_works = settings.enabled && laravel::crypt::encrypt_string("probe").is_ok();
        let env_name = Some(config.app.env.as_str());
        match start(&settings, env_name, key_works, &self.central) {
            Start::Off => Ok(()),
            Start::On(mut armed) => {
                armed.tests = has_test_page(config);
                if armed.mount.open_to_everyone {
                    tracing::warn!(
                        "TENANCY_PRO_ADMIN_ALLOW_IPS admits very wide networks to the admin console"
                    );
                }
                if !armed.mount.loopback && armed.mount.network.proxies.is_empty() {
                    tracing::warn!(
                        "the admin console answers only over HTTPS that a proxy listed in \
                         TENANCY_PRO_ADMIN_PROXIES reports: none is listed"
                    );
                }
                let _ = self.switch.0.set(*armed);
                Ok(())
            }
            Start::Refuse(reason) => Err(laravel::Error::msg(reason)),
        }
    }
}
