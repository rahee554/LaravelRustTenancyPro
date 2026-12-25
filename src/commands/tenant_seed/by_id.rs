//! Default data of one tenant by its id, for the console's job. The connection, the registration
//! and the ledger are those of `tenant:seed`; the enabled modules come from the module store.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};

use laravel::container::resolve;

use super::{connection_config, register, seed_connection_name, verified};
use crate::backend::{BackendResult, BoxFuture, TenancyBackend};
use crate::commands::TenantModuleStore;
use crate::middleware::registered_engines;
use crate::modules::TenantModules;
use crate::ops::backup::StopFlag;
use crate::ops::pending_of;
use crate::optional::optional;
use crate::plan::Target;
use crate::queue::TenantLoader;
use crate::scope::TenantScope;
use crate::seeding::{ModuleSeeders, SeedLedger, SeedTarget, seed_modules};
use crate::tenant::TenantId;

/// What a run did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Seeded {
    /// Modules whose default data was added now.
    pub(crate) added: Vec<String>,
    /// Asked for, and in the ledger before.
    pub(crate) already: Vec<String>,
}

/// Where a run stopped. `words` holds no text of a driver or a seeder.
#[derive(Debug)]
pub(crate) struct SeedFailure {
    pub(crate) added: Vec<String>,
    pub(crate) words: String,
}

impl From<&str> for SeedFailure {
    fn from(words: &str) -> Self {
        Self {
            added: Vec::new(),
            words: words.to_owned(),
        }
    }
}

/// Adds the default data of `only`, or of every enabled module that has some, in dependency
/// order. A module is recorded after its seeder succeeded, so a failed one runs again from its
/// start next time: seeders must be safe to repeat.
pub(crate) async fn seed_tenant(
    id: &str,
    only: Option<&str>,
    stop: &StopFlag,
) -> Result<Seeded, SeedFailure> {
    let unreadable = "The tenant's modules could not be read.";
    let (Ok(store), Ok(ledger), Ok(seeders)) = (
        resolve::<dyn TenantModuleStore>().await,
        resolve::<dyn SeedLedger>().await,
        resolve::<ModuleSeeders>().await,
    ) else {
        return Err("The application registers no modules with seeders.".into());
    };
    let id = TenantId::new(id).map_err(|_| SeedFailure::from("This is no tenant id."))?;
    let stored = store
        .stored(&id)
        .await
        .map_err(|_| SeedFailure::from(unreadable))?
        .ok_or_else(|| SeedFailure::from("There is no tenant with this id."))?;
    let catalog = store.catalog();
    let enabled = TenantModules::from_selection(catalog, stored.iter().map(String::as_str))
        .and_then(|modules| modules.in_migration_order(catalog))
        .map_err(|_| SeedFailure::from("The tenant has a module the code does not know."))?;
    let wanted: Vec<String> = enabled
        .into_iter()
        .filter(|key| only.is_none_or(|only| only == key) && seeders.has(key))
        .collect();
    if only.is_some() && wanted.is_empty() {
        return Err("The module is not on for this tenant, or has no default data.".into());
    }
    let done = ledger
        .seeded(id.as_str())
        .await
        .map_err(|_| SeedFailure::from("The seed ledger could not be read."))?;
    let (already, todo): (Vec<String>, Vec<String>) =
        wanted.into_iter().partition(|key| done.contains(key));
    let mut seeded = Seeded {
        added: Vec::new(),
        already,
    };
    if todo.is_empty() {
        return Ok(seeded);
    }
    migrated(&id).await?;

    let loader = resolve::<dyn TenantLoader>()
        .await
        .map_err(|_| SeedFailure::from("The application registers no tenant loader."))?;
    let tenant = loader
        .load(&id)
        .await
        .map_err(|_| SeedFailure::from("The tenant could not be loaded."))?
        .filter(|tenant| tenant.id == id)
        .ok_or_else(|| SeedFailure::from("The tenant could not be loaded."))?;
    let no_engine = "No tenant database engine fits this tenant.";
    let engines = registered_engines()
        .await
        .map_err(|_| SeedFailure::from(no_engine))?
        .ok_or_else(|| SeedFailure::from(no_engine))?;
    let engine = engines
        .resolve(&tenant.database)
        .map_err(|_| SeedFailure::from(no_engine))?;
    let scope = TenantScope::for_tenant(&tenant).map_err(|_| {
        SeedFailure::from("The tenant is not active: activate it, then add the default data.")
    })?;
    let target = SeedTarget::on_private_connection(scope, seed_connection_name(&tenant.id));
    let unconnected = "The tenant's database connection could not be set up.";
    engine.ready(&tenant.id, &tenant.database.name).await;
    let config = connection_config(engine, &tenant).map_err(|_| SeedFailure::from(unconnected))?;
    let _added = register(target.connection(), config, engine, &tenant)
        .map_err(|_| SeedFailure::from(unconnected))?;
    verified(target.connection(), &tenant)
        .await
        .map_err(|why| SeedFailure::from(why.0.as_str()))?;

    for module in todo {
        // A suspension while an earlier seeder ran counts for the next one.
        let why = if stop.is_stopped() {
            Some("Cancelled.")
        } else if !active(&*loader, &id).await {
            Some("The tenant is no longer active, so nothing more was added.")
        } else {
            None
        };
        if let Some(why) = why {
            return Err(SeedFailure {
                added: seeded.added,
                words: why.to_owned(),
            });
        }
        let watched = Watched {
            ledger: &*ledger,
            lost: AtomicBool::new(false),
        };
        let one = std::slice::from_ref(&module);
        if seed_modules(&watched, &seeders, &target, one)
            .await
            .is_err()
        {
            let words = if watched.lost.load(Ordering::Relaxed) {
                tracing::warn!(tenant = %id, module = %module, "the seed ledger was not written");
                format!(
                    "The default data of `{module}` was added, but the seed ledger could not \
                     record it. Run Seed again once the central database works: the seeder of \
                     `{module}` then runs a second time."
                )
            } else {
                tracing::warn!(tenant = %id, module = %module, "a module seeder failed");
                format!(
                    "The default data of `{module}` failed. The reason is not shown here; \
                     `tenant:seed --domain=<the tenant's domain> --module={module}` on the server \
                     prints it. Run Seed again to go on from `{module}`."
                )
            };
            return Err(SeedFailure {
                words,
                added: seeded.added,
            });
        }
        seeded.added.push(module);
    }
    Ok(seeded)
}

async fn active(loader: &dyn TenantLoader, id: &TenantId) -> bool {
    let Ok(Some(tenant)) = loader.load(id).await else {
        return false;
    };
    tenant.id == *id && TenantScope::for_tenant(&tenant).is_ok()
}

/// The ledger, noting a write that failed: the seeder had then already succeeded.
struct Watched<'l> {
    ledger: &'l dyn SeedLedger,
    lost: AtomicBool,
}

impl SeedLedger for Watched<'_> {
    fn seeded<'a>(&'a self, tenant: &'a str) -> BoxFuture<'a, BackendResult<BTreeSet<String>>> {
        self.ledger.seeded(tenant)
    }

    fn record<'a>(&'a self, tenant: &'a str, module: &'a str) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let done = self.ledger.record(tenant, module).await;
            if done.is_err() {
                self.lost.store(true, Ordering::Relaxed);
            }
            done
        })
    }
}

/// Default data goes into finished tables only.
async fn migrated(id: &TenantId) -> Result<(), SeedFailure> {
    let unknown = "Whether the tenant's migrations have run could not be told.";
    let Some(backend) = optional::<dyn TenancyBackend>()
        .await
        .map_err(|_| SeedFailure::from(unknown))?
    else {
        return Ok(());
    };
    let target = Target::Tenant(id.as_str().to_owned());
    let status = pending_of(&*backend, &target)
        .await
        .map_err(|_| SeedFailure::from(unknown))?;
    if status.pending.is_empty() {
        Ok(())
    } else {
        Err("Migrations are waiting: migrate the tenant first.".into())
    }
}
