//! [`ModuleBackend`]: the package's [`TenancyBackend`] for tenants on PostgreSQL and SQLite, with
//! a central database of any engine. It builds each tenant's migration set from the module
//! catalog and the tenant's stored modules, so an application gives only its catalog, its
//! migrations and its seeders.
//!
//! - A tenant's stored engine decides who handles it; an empty one means the default engine.
//!   A tenant on MySQL or MariaDB goes to the other backend the application was given.
//! - PostgreSQL migrations run as the administrator, who owns the tables (ADR-0010). SQLite
//!   migrations run on the tenant's file.

mod guard;
mod loader;
mod port;
mod row;
mod runner;
#[cfg(any(test, feature = "postgres"))]
mod sets;

use std::sync::Arc;

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection, Migrations};

use crate::backend::{BackendError, BackendResult, BoxFuture, TenancyBackend};
use crate::commands::TenantModuleStore;
use crate::config::TenancyConfig;
use crate::identity::admission;
use crate::laravel::ModuleMigrations;
#[cfg(feature = "sqlite")]
use crate::middleware::TenantEngine;
use crate::middleware::{ConnectionSettings, registered_engines};
use crate::module_store::{SqlSeedLedger, sql};
use crate::modules::{ModuleCatalog, TenantModules};
use crate::optional::optional;
use crate::plan::{Target, modules_to_seed};
use crate::seeding::{ModuleSeeders, SeedLedger};
#[cfg(feature = "sqlite")]
use crate::sqlite::TenantFile;
use crate::tenant::{Tenant, TenantId};

#[cfg(feature = "sqlite")]
pub(crate) use guard::during_create;
#[cfg(feature = "mysql")]
pub(crate) use guard::mysql_registered;
pub(crate) use guard::{declare_stacks, problem as stack_problem, serve};
pub use loader::{ModuleTenantConnections, ModuleTenantLoader};
pub(crate) use row::Central;
use row::{Home, TenantRow};
pub(crate) use runner::{check_requested, names, run_locked};
#[cfg(feature = "postgres")]
pub(crate) use sets::differ;

/// How the migrations of an engine log in, when it is not the way requests do.
pub(crate) trait AdminLogin: Send + Sync {
    /// The administrator's connection to the database of `tenant`.
    fn login<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, BackendResult<ConnectionConfig>>;
}

/// The package's backend for PostgreSQL and SQLite tenants. Build it with
/// [`TenancyModules`](crate::module_store::TenancyModules) or `PostgresTenancy`.
pub struct ModuleBackend {
    central: Central,
    catalog: Arc<ModuleCatalog>,
    modules: Arc<ModuleMigrations>,
    seeders: ModuleSeeders,
    postgres: Option<Arc<dyn AdminLogin>>,
    other: Option<Arc<dyn TenancyBackend>>,
}

/// Who handles a target.
enum Route<'a> {
    /// The central database, here.
    Central,
    /// A tenant, here.
    Tenant(Box<(TenantRow, Home)>),
    Theirs(&'a dyn TenancyBackend),
}

impl ModuleBackend {
    pub(crate) fn new(
        central: Central,
        catalog: ModuleCatalog,
        modules: ModuleMigrations,
        seeders: ModuleSeeders,
    ) -> Self {
        Self {
            central,
            catalog: Arc::new(catalog),
            modules: Arc::new(modules),
            seeders,
            postgres: None,
            other: None,
        }
    }

    #[cfg(feature = "postgres")]
    pub(crate) fn with_postgres(mut self, login: Arc<dyn AdminLogin>) -> Self {
        self.central = self.central.with_postgres();
        self.postgres = Some(login);
        self
    }

    /// The backend of the tenants on other engines.
    #[cfg(feature = "postgres")]
    pub(crate) fn with_other(mut self, other: Arc<dyn TenancyBackend>) -> Self {
        self.other = Some(other);
        self
    }

    async fn route(&self, target: &Target) -> BackendResult<Route<'_>> {
        let other = self.other.as_deref();
        let Target::Tenant(id) = target else {
            return Ok(other.map_or(Route::Central, Route::Theirs));
        };
        let id = TenantId::new(id.as_str()).map_err(|_| refused("invalid tenant id"))?;
        let row = self
            .central
            .fetch(&id)
            .await?
            .ok_or_else(|| refused("tenant is unknown"))?;
        let home = self.central.home(&row, other.is_some()).await?;
        match (home, other) {
            (Home::Other, Some(other)) => Ok(Route::Theirs(other)),
            _ => Ok(Route::Tenant(Box::new((row, home)))),
        }
    }

    /// The tenant's enabled modules, read from the module store the console writes.
    async fn enabled(&self, id: &str) -> BackendResult<TenantModules> {
        let id = TenantId::new(id).map_err(|_| refused("invalid tenant id"))?;
        let store = optional::<dyn TenantModuleStore>()
            .await
            .map_err(|_| refused("the module store cannot be built"))?;
        let stored = match store {
            Some(store) => store.stored(&id).await,
            None => sql::stored(&self.central.name(), id.as_str()).await,
        }
        .map_err(|error| hidden("reading the tenant's modules failed", &error))?;
        let keys = stored.ok_or_else(|| refused("tenant is unknown"))?;
        TenantModules::from_selection(&self.catalog, keys.iter().map(String::as_str))
            .map_err(|_| refused("the tenant's modules do not match the catalog"))
    }

    /// The migration set of an own target.
    async fn set(&self, route: &Route<'_>) -> BackendResult<Migrations> {
        match route {
            Route::Tenant(tenant) => {
                let modules = self.enabled(&tenant.0.id).await?;
                self.modules
                    .for_tenant(&self.catalog, &modules)
                    .map_err(|error| {
                        tracing::error!(%error, "a tenant's migration set cannot be built");
                        refused("the tenant's migration set cannot be built")
                    })
            }
            Route::Central | Route::Theirs(_) => {
                let mut set = Migrations::default();
                set.add(crate::migrations::central_migrations());
                Ok(set)
            }
        }
    }

    /// Where the migrations of an own target run. A database that is not the tenant's is refused
    /// ([`crate::identity`]).
    async fn config(&self, route: Route<'_>) -> BackendResult<ConnectionConfig> {
        let Route::Tenant(tenant) = route else {
            return db::manager()
                .configuration(&self.central.name())
                .map_err(|_| refused("the central database connection is unavailable"));
        };
        let (tenant, config) = self.tenant_config(*tenant).await?;
        admission::config(&config, &tenant.id, &tenant.database).await?;
        Ok(config)
    }

    /// The tenant of a row and its configuration; the database is not checked here.
    async fn tenant_config(
        &self,
        of: (TenantRow, Home),
    ) -> BackendResult<(Tenant, ConnectionConfig)> {
        let (tenant, config) = self.config_if_there(of).await?;
        let config = config.ok_or_else(|| refused("the tenant's database settings are invalid"))?;
        Ok((tenant, config))
    }

    /// [`tenant_config`](Self::tenant_config), with `None` for a SQLite tenant whose file is gone.
    async fn config_if_there(
        &self,
        (row, home): (TenantRow, Home),
    ) -> BackendResult<(Tenant, Option<ConnectionConfig>)> {
        let tenant = self.central.tenant(row, home)?;
        if home == Home::Postgres {
            let login = self
                .postgres
                .as_ref()
                .ok_or_else(|| refused("no PostgreSQL administrator is configured"))?
                .login(&tenant)
                .await?;
            return Ok((tenant, Some(login)));
        }
        let engines = registered_engines()
            .await
            .map_err(|error| {
                tracing::error!(%error, "the tenant database engines cannot be read");
                refused("refusing: the tenant database engines cannot be read")
            })?
            .ok_or_else(|| refused("no tenant database engine is registered"))?;
        let config = laravel::config()
            .get::<TenancyConfig>()
            .cloned()
            .unwrap_or_default();
        let engine = engines.resolve(&tenant.database).map_err(|error| {
            tracing::error!(%error, "a tenant's database engine is refused");
            refused("refusing: the tenant's database engine is not registered")
        })?;
        engine.ready(&tenant.id, &tenant.database.name).await;
        #[cfg(feature = "sqlite")]
        if let TenantEngine::Sqlite(directory) = engine
            && let Ok(file) = TenantFile::for_tenant(directory, &tenant.id, &tenant.database.name)
            && matches!(file.path().try_exists(), Ok(false))
        {
            return Ok((tenant, None));
        }
        let config = engine
            .connection_config(&ConnectionSettings::from_config(&config), &tenant, 2)
            .map_err(|_| refused("the tenant's database settings are invalid"))?;
        Ok((tenant, Some(config)))
    }

    async fn open(&self, route: Route<'_>) -> BackendResult<Connection> {
        // Only `recorded_migrations` opens here; the migration runner takes no limit.
        let config = crate::ops::bounded::bounded(
            self.config(route).await?.max_connections(1),
            crate::ops::bounded::CONSOLE,
        );
        db::manager()
            .connect(config)
            .map_err(|_| refused("opening the database connection failed"))
    }

    async fn pending_modules(&self, id: &str) -> BackendResult<Vec<String>> {
        let with_seeder: Vec<String> = self
            .enabled(id)
            .await?
            .keys()
            .filter(|key| self.seeders.has(key))
            .map(str::to_owned)
            .collect();
        let registered = optional::<dyn SeedLedger>()
            .await
            .map_err(|_| refused("the seed ledger cannot be built"))?;
        let done = match registered {
            Some(ledger) => ledger.seeded(id).await,
            None => {
                SqlSeedLedger::new(Some(self.central.name()))
                    .seeded(id)
                    .await
            }
        }
        .map_err(|error| hidden("reading the seed ledger failed", &error))?;
        Ok(modules_to_seed(&with_seeder, &done))
    }
}

fn refused(text: &str) -> BackendError {
    BackendError::new(text)
}

/// A fixed text for the caller; the cause, which may be the driver's, goes to the log.
fn hidden(text: &str, error: &BackendError) -> BackendError {
    tracing::error!(%error, "{text}");
    refused(text)
}
