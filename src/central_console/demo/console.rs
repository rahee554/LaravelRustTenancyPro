//! The demo as a whole: its state, and the two providers it brings so that an application needs
//! none of its own.

use std::sync::Arc;

use laravel::config::Config;
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use super::open::DemoState;
use super::settings::DemoSettings;
use super::setup;
use crate::central_console::options::ConsoleOptions;
use crate::{CentralDomains, TenancyAdminProvider, TenancyServiceProvider};

/// The console's host in the demo: the name every computer has for itself.
const HOST: &str = "localhost";

pub(in crate::central_console) struct Demo {
    state: Arc<DemoState>,
    tenancy: TenancyServiceProvider,
    admin: TenancyAdminProvider,
}

impl Demo {
    pub(in crate::central_console) fn new(
        config: &Config,
        settings: DemoSettings,
    ) -> laravel::Result<Self> {
        let (state, tenancy) = setup::tenancy(config, settings)?;
        let domains =
            CentralDomains::parse([HOST]).map_err(|e| laravel::Error::msg(e.to_string()))?;
        // Its tables are made in the demo's registry (`schema`), not by the application's
        // `migrate`.
        let admin = TenancyAdminProvider::new()
            .with_central_domains(domains)
            .without_migrations();
        Ok(Self {
            state,
            tenancy,
            admin,
        })
    }

    pub(in crate::central_console) fn register(&self, app: &mut Registrar) {
        self.tenancy.register(app);
        setup::register(app, &self.state);
        self.admin.register(app);
    }

    pub(in crate::central_console) fn options(&self) -> ConsoleOptions {
        setup::options(&self.state)
    }

    /// The console's settings are checked first: with unsafe ones no tenant is made.
    pub(in crate::central_console) async fn boot(
        &self,
        app: &Container,
        worker: bool,
    ) -> laravel::Result<()> {
        self.admin.boot(app).await?;
        self.tenancy.boot(app).await?;
        setup::boot(&self.state, worker).await
    }
}
