//! The backend, tenant loader and connection lookup for an application that has no database
//! stack of its own to register them, such as one on SQLite tenants.

use std::sync::Arc;

use laravel::container::Registrar;

use super::TenancyModules;
use crate::module_backend::{
    Central, ModuleBackend, ModuleTenantConnections, ModuleTenantLoader, serve,
};

impl TenancyModules {
    /// Also registers the package's `TenancyBackend`, tenant loader and connection lookup, which
    /// serve SQLite tenants. One registered after this call replaces the package's, and the boot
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
}
