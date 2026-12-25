//! The backend, tenant loader and connection lookup for an application that has no database
//! stack of its own to register them, such as one on SQLite tenants.

use std::sync::Arc;

use laravel::container::Registrar;

use super::TenancyModules;
use crate::domain::CentralDomains;
use crate::module_backend::{
    Central, ModuleBackend, ModuleTenantConnections, ModuleTenantLoader, serve,
};

impl TenancyModules {
    /// Also registers the package's `TenancyBackend`, tenant loader and connection lookup, which
    /// serve SQLite tenants, and (feature `sqlite`) the `TenantAdmin` and `DeletionSchedule` of
    /// the `tenant:*` commands. To use an admin of your own, register it after
    /// [`register`](Self::register). A backend, loader or connection lookup registered after this call replaces the package's, and the boot
    /// then fails unless [`allow_replacement`](Self::allow_replacement) was called.
    #[must_use]
    pub fn with_backend(mut self) -> Self {
        self.serving = true;
        self
    }

    /// Lets the application replace the backend, loader or connection lookup.
    #[must_use]
    pub fn allow_replacement(mut self) -> Self {
        self.allow_replacement = true;
        self
    }

    /// The application's own domains, which `tenant:create` and `tenant:domain:attach` refuse as a
    /// tenant's.
    #[must_use]
    pub fn with_central_domains(mut self, domains: CentralDomains) -> Self {
        self.central_domains = domains;
        self
    }

    /// The backend, for `InitializeTenancy`.
    pub fn backend(&self) -> Arc<ModuleBackend> {
        Arc::new(ModuleBackend::new(
            self.central(),
            self.catalog.clone(),
            self.migrations.clone(),
            self.seeders.clone(),
        ))
    }

    /// The tenant loader, for `InitializeTenancy` and `TenantJobRuntime`.
    pub fn loader(&self) -> Arc<ModuleTenantLoader> {
        Arc::new(ModuleTenantLoader::new(self.central(), None))
    }

    fn central(&self) -> Central {
        Central::new(self.connection.clone(), None)
    }
}

pub(super) fn register(modules: &TenancyModules, app: &mut Registrar) {
    serve(
        app,
        "TenancyModules",
        modules.allow_replacement,
        false,
        modules.backend(),
        modules.loader(),
        ModuleTenantConnections::new(modules.central(), None),
    );
    #[cfg(feature = "sqlite")]
    register_admin(modules, app);
}

/// What the commands that create, change and drop tenants need.
#[cfg(feature = "sqlite")]
fn register_admin(modules: &TenancyModules, app: &mut Registrar) {
    use crate::ops::admin::TenantAdmin;
    use crate::ops::delete::{DeletionSchedule, SqlDeletionSchedule};
    use crate::sqlite::admin::SqliteTenantAdmin;

    let connection = modules.connection.clone();
    let central = connection
        .clone()
        .unwrap_or_else(|| app.config().database.default.clone());
    app.instance(crate::sqlite::dropping::CentralName(central.clone()));
    let admin = SqliteTenantAdmin::registered(connection, modules.central_domains.clone());
    app.instance_as::<dyn TenantAdmin>(Arc::new(admin));
    app.instance_as::<dyn DeletionSchedule>(Arc::new(SqlDeletionSchedule::new(central)));
}
