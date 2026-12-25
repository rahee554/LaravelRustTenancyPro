//! What the module pages, actions and jobs share: the application's registration and who uses
//! what. Lists read central tables only; they never open a tenant database.

use std::collections::{BTreeMap, BTreeSet};

use laravel::container::Inject;
use laravel::db::Connection;
use laravel_database::db::migrations::MigrationsInternals as _;

use crate::commands::TenantModuleStore;
use crate::laravel::ModuleMigrations;
use crate::module_rules::Rules;
use crate::modules::{CORE, ModuleCatalog, TenantModules};
use crate::optional::optional;
use crate::seeding::{ModuleSeeders, SeedLedger};

/// Shown when the application registers no modules. Backticks become code.
pub(crate) const NONE: &str = "No modules are registered: register them in code with \
    `TenancyModules::new(catalog, migrations, seeders).register(app)` (`MysqlTenancy` does this \
    for you).";

/// The application's modules.
pub(crate) struct Registered {
    pub(crate) store: Inject<dyn TenantModuleStore>,
    migrations: Option<Inject<ModuleMigrations>>,
    seeders: Option<Inject<ModuleSeeders>>,
    pub(crate) ledger: Option<Inject<dyn SeedLedger>>,
    pub(crate) rules: Rules,
    /// How often the rules were saved; a save names it.
    pub(crate) revision: u64,
}

pub(crate) async fn registered() -> laravel::Result<Option<Registered>> {
    let Some(store) = optional::<dyn TenantModuleStore>().await? else {
        return Ok(None);
    };
    let failed = |error: crate::backend::BackendError| laravel::Error::msg(error.to_string());
    // Before the rules: a save in between then makes this revision the old one.
    let revision = store.rules_revision().await.map_err(failed)?;
    let rules = store.rules().await.map_err(failed)?;
    Ok(Some(Registered {
        rules,
        revision,
        store,
        migrations: optional::<ModuleMigrations>().await?,
        seeders: optional::<ModuleSeeders>().await?,
        ledger: optional::<dyn SeedLedger>().await?,
    }))
}

impl Registered {
    pub(crate) fn catalog(&self) -> &ModuleCatalog {
        self.store.catalog()
    }

    /// Everything `module` needs, directly or not, without core.
    pub(crate) fn needs(&self, module: &str) -> Vec<String> {
        let mut needs = self.catalog().resolve([module]).unwrap_or_default();
        needs.retain(|key| key != module && key != CORE);
        needs
    }

    /// The names of the module's own migrations; `None` when they are not registered.
    pub(crate) fn migrations_of(&self, module: &str) -> Option<Vec<String>> {
        let migrations = self.migrations.as_ref()?;
        let catalog = self.catalog();
        let tenant = TenantModules::from_selection(catalog, [module]).ok()?;
        let selection = migrations.selection(catalog, &tenant).ok()?;
        let (_, set) = selection.into_iter().find(|(key, _)| key == module)?;
        Some(
            set()
                .by_name()
                .keys()
                .map(|name| (*name).to_owned())
                .collect(),
        )
    }

    pub(crate) fn seedable(&self, module: &str) -> bool {
        self.seeders.as_ref().is_some_and(|s| s.has(module))
    }

    /// Whether every tenant has the module.
    pub(crate) fn for_everyone(&self, module: &str) -> bool {
        self.rules
            .always(self.catalog())
            .is_ok_and(|always| always.iter().any(|key| key == module))
    }
}

/// Whether every chosen key is a module of the application. No choice is fine.
pub(crate) async fn known(chosen: Option<&[String]>) -> laravel::Result<bool> {
    let Some(chosen) = chosen else {
        return Ok(true);
    };
    Ok(match registered().await? {
        Some(modules) => chosen.iter().all(|key| modules.catalog().contains(key)),
        None => chosen.is_empty(),
    })
}

/// Who has which module and which default data.
pub(crate) struct Usage {
    /// Every tenant and its status.
    pub(crate) tenants: Vec<(String, String)>,
    on: Option<BTreeMap<String, BTreeSet<String>>>,
    /// When each (tenant, module) got its default data; `None` when the ledger cannot list it.
    pub(crate) seeded: Option<BTreeMap<(String, String), Option<String>>>,
}

pub(crate) async fn usage(conn: &Connection, modules: &Registered) -> laravel::Result<Usage> {
    let failed = |error: crate::backend::BackendError| laravel::Error::msg(error.to_string());
    let tenants = conn
        .table("tenants")
        .select(["id", "status"])
        .order_by(laravel::db::col("id").asc())
        .get::<(String, String)>()
        .await?;
    let on = modules.store.everyone().await.map_err(failed)?.map(|rows| {
        let mut on: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (tenant, module) in rows {
            on.entry(module).or_default().insert(tenant);
        }
        on
    });
    let seeded = match &modules.ledger {
        Some(ledger) => ledger.records(None).await.map_err(failed)?,
        None => None,
    };
    let seeded = seeded.map(|rows| {
        rows.into_iter()
            .map(|row| ((row.tenant, row.module), row.at))
            .collect()
    });
    Ok(Usage {
        tenants,
        on,
        seeded,
    })
}

impl Usage {
    /// The tenants that have `module`, with their status; `None` when the store cannot tell.
    pub(crate) fn users(&self, module: &str) -> Option<Vec<&(String, String)>> {
        if module == CORE {
            return Some(self.tenants.iter().collect());
        }
        let on = self.on.as_ref()?.get(module);
        Some(
            self.tenants
                .iter()
                .filter(|(id, _)| on.is_some_and(|set| set.contains(id)))
                .collect(),
        )
    }

    /// `None` when the store cannot tell.
    fn has_module(&self, tenant: &str, module: &str) -> Option<bool> {
        if module == CORE {
            return Some(true);
        }
        let on = self.on.as_ref()?;
        Some(on.get(module).is_some_and(|set| set.contains(tenant)))
    }

    fn active(&self) -> impl Iterator<Item = &str> {
        self.tenants
            .iter()
            .filter(|(_, status)| status == "active")
            .map(|(id, _)| id.as_str())
    }

    /// Whether the store lists who has which module.
    pub(crate) fn knows_modules(&self) -> bool {
        self.on.is_some()
    }

    /// The tenants that lack one of `modules`, whatever their status: the rule writes central
    /// rows only, and one that is activated later must have the module. All when it cannot be told.
    pub(crate) fn lacking(&self, modules: &[String]) -> Vec<String> {
        self.tenants
            .iter()
            .map(|(id, _)| id.as_str())
            .filter(|id| {
                modules
                    .iter()
                    .any(|module| self.has_module(id, module) != Some(true))
            })
            .map(str::to_owned)
            .collect()
    }

    pub(crate) fn has_data(&self, tenant: &str, module: &str) -> Option<bool> {
        let key = (tenant.to_owned(), module.to_owned());
        Some(self.seeded.as_ref()?.contains_key(&key))
    }

    /// The active tenants that lack default data of one of `modules`. All active ones when it
    /// cannot be told: their job items then say that there is nothing to do.
    pub(crate) fn needing(&self, modules: &[String]) -> Vec<String> {
        self.active()
            .filter(|id| {
                modules.iter().any(|module| {
                    self.has_module(id, module) != Some(false)
                        && self.has_data(id, module) != Some(true)
                })
            })
            .map(str::to_owned)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tenant_without_the_module_is_taken_whatever_its_status() {
        let tenant = |id: &str, status: &str| (id.to_owned(), status.to_owned());
        let has = BTreeSet::from(["acme".to_owned()]);
        let usage = Usage {
            tenants: vec![
                tenant("acme", "active"),
                tenant("beta", "active"),
                tenant("gone", "suspended"),
            ],
            on: Some(BTreeMap::from([("extra".to_owned(), has)])),
            seeded: None,
        };
        assert_eq!(usage.lacking(&["extra".to_owned()]), ["beta", "gone"]);
    }
}
