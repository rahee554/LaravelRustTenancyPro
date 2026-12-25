//! Modules on any central database: one call registers the catalog, the tenant migrations, the
//! seeders, a [`TenantModuleStore`] and a [`SeedLedger`] over the crate's central tables.
//! `MysqlTenancy` does its own registration; do not use both.

pub(crate) mod ledger;
pub(crate) mod rules;
mod serving;
pub(crate) mod sql;
pub(crate) mod types;

use std::sync::Arc;

use laravel::container::Registrar;

use crate::backend::BackendResult;
use crate::commands::TenantModuleStore;
use crate::domain::CentralDomains;
use crate::laravel::ModuleMigrations;
use crate::module_file::{AppModules, ModuleFileError};
use crate::module_rules::{Change, Diff, Refusal, decide};
use crate::modules::ModuleCatalog;
use crate::seeding::{ModuleSeeders, SeedLedger};
use crate::tenant::TenantId;

pub use ledger::SqlSeedLedger;
pub use sql::SqlTenantModuleStore;

mod ask;
pub use ask::{current_modules, modules_of};

/// The application's modules, registered in one call from `Application::with_services`.
///
/// ```ignore
/// TenancyModules::new(catalog, migrations, seeders).register(app);
/// ```
///
/// The application's `TenancyBackend` must build each tenant's migration set from that tenant's
/// stored modules ([`ModuleMigrations::for_tenant`]).
#[derive(Clone)]
pub struct TenancyModules {
    catalog: ModuleCatalog,
    migrations: ModuleMigrations,
    seeders: ModuleSeeders,
    connection: Option<String>,
    central_domains: CentralDomains,
    serving: bool,
    allow_replacement: bool,
}

impl TenancyModules {
    /// The modules, each one's tenant migrations and the seeders of those with default data.
    pub fn new(
        catalog: ModuleCatalog,
        migrations: ModuleMigrations,
        seeders: ModuleSeeders,
    ) -> Self {
        Self {
            catalog,
            migrations,
            seeders,
            connection: None,
            central_domains: CentralDomains::default(),
            serving: false,
            allow_replacement: false,
        }
    }

    /// The modules of a module file (`docs/MODULES.md`): `migrations` is every tenant migration of
    /// the application, `seeders` are registered under the names the file uses. The error says
    /// which entry is wrong; let it stop the start.
    pub fn from_json(
        json: &str,
        migrations: laravel::db::Migrations,
        seeders: ModuleSeeders,
    ) -> Result<Self, ModuleFileError> {
        AppModules::from_json(json, migrations, seeders).map(Self::from)
    }

    /// The central connection, when it is not the application's default one.
    #[must_use]
    pub fn on(mut self, connection: impl Into<String>) -> Self {
        self.connection = Some(connection.into());
        self
    }

    /// Registers everything the module commands and the console read.
    pub fn register(self, app: &mut Registrar) {
        if self.serving {
            serving::register(&self, app);
        }
        if let Some(central) = &self.connection {
            app.instance(crate::request_path::CentralName(central.clone()));
        }
        let store = SqlTenantModuleStore::new(self.catalog, self.connection.clone());
        app.instance_as::<dyn TenantModuleStore>(Arc::new(store));
        let ledger = SqlSeedLedger::new(self.connection);
        app.instance_as::<dyn SeedLedger>(Arc::new(ledger));
        app.instance(self.migrations);
        app.instance(self.seeders);
    }
}

impl From<AppModules> for TenancyModules {
    fn from(modules: AppModules) -> Self {
        Self::new(modules.catalog, modules.migrations, modules.seeders)
    }
}

/// A change through the store's own `insert` and `remove`, for a store without a transaction of
/// its own: two changes to one tenant at once can then both pass the check.
pub(crate) async fn change_unlocked<S: TenantModuleStore + ?Sized>(
    store: &S,
    tenant: &TenantId,
    change: &Change,
    by: &str,
) -> BackendResult<Option<Result<Diff, Refusal>>> {
    let Some(stored) = store.stored(tenant).await? else {
        return Ok(None);
    };
    let rules = store.rules().await?;
    let diff = match decide(store.catalog(), &stored, &rules, change) {
        Ok(diff) => diff,
        Err(refusal) => return Ok(Some(Err(refusal))),
    };
    if !diff.added.is_empty() {
        store.insert(tenant, &diff.added, by).await?;
    }
    for module in &diff.removed {
        store.remove(tenant, module).await?;
    }
    Ok(Some(Ok(diff)))
}
