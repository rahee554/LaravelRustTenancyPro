//! [`PostgresTenancy`]: the whole PostgreSQL stack registered in one call.

use std::sync::Arc;

use laravel::container::Registrar;

use super::{PostgresAdminSettings, PostgresTenantAdmin};
use crate::backend::{BackendError, BackendResult, TenancyBackend};
use crate::db_users::DbUsers;
use crate::laravel::ModuleMigrations;
use crate::module_backend::{
    Central, ModuleBackend, ModuleTenantConnections, ModuleTenantLoader, differ, serve,
};
use crate::module_store::TenancyModules;
use crate::modules::ModuleCatalog;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::TenantConnections;
use crate::ops::delete::{DeletionSchedule, SqlDeletionSchedule};
use crate::postgres::PostgresDbAccounts;
use crate::queue::TenantLoader;
use crate::request_path::CentralName;
use crate::seeding::ModuleSeeders;

/// The stack of the tenants on another engine.
#[derive(Clone)]
pub struct OtherStack {
    /// Creates and drops tenants.
    pub admin: Arc<dyn TenantAdmin>,
    /// Migrates and seeds tenants.
    pub backend: Arc<dyn TenancyBackend>,
    /// Reads tenants for requests.
    pub loader: Arc<dyn TenantLoader>,
    /// Gives backups a tenant's connection.
    pub connections: Arc<dyn TenantConnections>,
    /// Its modules, which must be the same as this stack's.
    pub catalog: Arc<ModuleCatalog>,
    /// Each module's migrations.
    pub migrations: Arc<ModuleMigrations>,
    /// Each module's seeders.
    pub seeders: ModuleSeeders,
}

#[cfg(feature = "mysql")]
impl From<&crate::mysql::MysqlTenancy> for OtherStack {
    fn from(mysql: &crate::mysql::MysqlTenancy) -> Self {
        Self {
            admin: mysql.admin(),
            backend: mysql.backend(),
            loader: mysql.loader(),
            connections: mysql.connections(),
            catalog: mysql.catalog(),
            migrations: mysql.migrations(),
            seeders: mysql.seeders(),
        }
    }
}

/// Builds and registers the PostgreSQL admin, backend and loader.
pub struct PostgresTenancy {
    settings: Arc<PostgresAdminSettings>,
    catalog: ModuleCatalog,
    modules: ModuleMigrations,
    seeders: ModuleSeeders,
    other: Option<OtherStack>,
    allow_replacement: bool,
    without_backend: bool,
}

impl PostgresTenancy {
    /// `modules` are the tenant migrations of each module of `catalog`.
    pub fn new(
        settings: PostgresAdminSettings,
        catalog: ModuleCatalog,
        modules: ModuleMigrations,
    ) -> Self {
        Self {
            settings: Arc::new(settings),
            catalog,
            modules,
            seeders: ModuleSeeders::new(),
            other: None,
            allow_replacement: false,
            without_backend: false,
        }
    }

    /// The seeders of the modules that have default data.
    #[must_use]
    pub fn with_seeders(mut self, seeders: ModuleSeeders) -> Self {
        self.seeders = seeders;
        self
    }

    /// Keeps `other` (for example `&MysqlTenancy`) for the tenants that are not on PostgreSQL or
    /// SQLite. Register this after that stack.
    #[must_use]
    pub fn in_front_of(mut self, other: impl Into<OtherStack>) -> Self {
        self.other = Some(other.into());
        self
    }

    /// Lets the application replace the backend, loader or connection lookup.
    #[must_use]
    pub fn allow_replacement(mut self) -> Self {
        self.allow_replacement = true;
        self
    }

    /// Registers no backend, loader or connection lookup: the application has its own.
    #[must_use]
    pub fn without_backend(mut self) -> Self {
        self.without_backend = true;
        self
    }

    /// The backend, for `InitializeTenancy`. Ask after the other builder calls.
    pub fn backend(&self) -> Arc<ModuleBackend> {
        let backend = ModuleBackend::new(
            self.central(),
            self.catalog.clone(),
            self.modules.clone(),
            self.seeders.clone(),
        )
        .with_postgres(self.settings.clone());
        Arc::new(match &self.other {
            Some(other) => backend.with_other(other.backend.clone()),
            None => backend,
        })
    }

    /// The tenant loader, for `InitializeTenancy` and `TenantJobRuntime`.
    pub fn loader(&self) -> Arc<ModuleTenantLoader> {
        let other = self.other.as_ref().map(|other| other.loader.clone());
        Arc::new(ModuleTenantLoader::new(self.central(), other))
    }

    fn central(&self) -> Central {
        Central::new(
            Some(self.settings.central_connection.clone()),
            Some(self.settings.central_database.clone()),
        )
        .with_postgres()
    }

    /// Registers every port the crate's commands and console read. Call it from
    /// `Application::with_services`. It replaces ports registered before it; one registered
    /// afterwards replaces the package's. The application also registers its tenant engines (`TenantEngine::postgres` or
    /// `TenantEngines`).
    ///
    /// # Errors
    ///
    /// Nothing is registered when the other stack's module keys, migration names or seeder names
    /// differ from this one's: `tenant:seed` and `migrate:fresh` read one of each.
    pub fn register(&self, app: &mut Registrar) -> BackendResult<()> {
        if let Some(other) = &self.other {
            let ours = (&self.catalog, &self.modules, &self.seeders);
            let theirs = (&*other.catalog, &*other.migrations, &other.seeders);
            if let Some(what) = differ(ours, theirs) {
                return Err(BackendError::new(format!(
                    "refusing: the two tenancy stacks have different {what}"
                )));
            }
        }
        let settings = self.settings.clone();
        app.instance(CentralName(settings.central_connection.clone()));
        // The other stack has its own module store, seed ledger, deletion schedule and accounts.
        if self.other.is_none() {
            let central = settings.central_connection.clone();
            TenancyModules::new(
                self.catalog.clone(),
                self.modules.clone(),
                self.seeders.clone(),
            )
            .on(central.clone())
            .register(app);
            app.instance_as::<dyn DeletionSchedule>(Arc::new(SqlDeletionSchedule::new(central)));
            let accounts = PostgresDbAccounts::new(
                settings.admin_connection.clone(),
                settings.database_prefix.clone(),
                settings.roles.clone(),
                settings.tenants,
            );
            app.instance(DbUsers::new(
                settings.central_connection.clone(),
                Arc::new(accounts),
            ));
        }
        if !self.without_backend {
            let connections = self.other.as_ref().map(|other| other.connections.clone());
            serve(
                app,
                "PostgresTenancy",
                self.allow_replacement,
                self.other.is_some(),
                self.backend(),
                self.loader(),
                ModuleTenantConnections::new(self.central(), connections),
            );
        }
        let server = super::moves::PostgresMoveServer {
            settings: settings.clone(),
        };
        crate::moves::server::add_server(app, Arc::new(server));
        let admin = PostgresTenantAdmin {
            settings,
            catalog: Arc::new(self.catalog.clone()),
            modules: Arc::new(self.modules.clone()),
            other: self.other.as_ref().map(|other| other.admin.clone()),
        };
        app.instance_as::<dyn TenantAdmin>(Arc::new(admin));
        Ok(())
    }
}
