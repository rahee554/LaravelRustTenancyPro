//! Module seeders and the first-enable hook (D-006, D-007).
//!
//! Seeders are registered per module in a [`ModuleSeeders`] registry. They never run from `migrate`
//! or from a request. They run from an explicit command, or once when a module is first enabled for
//! a tenant. The central seed ledger ([`SeedLedger`]) records which modules were seeded, and
//! [`modules_to_seed`] keeps a second enable from seeding again.
//!
//! A seeder can still run twice, for example after a crash between running and recording. Every
//! seeder must therefore be idempotent (`first_or_create` or `upsert`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::plan::modules_to_seed;

/// The central seed ledger: which modules already ran their seeders for a tenant.
pub trait SeedLedger: Send + Sync {
    /// Modules whose seeders already ran for `tenant`. Read only.
    fn seeded<'a>(&'a self, tenant: &'a str) -> BoxFuture<'a, BackendResult<BTreeSet<String>>>;

    /// Records that `module`'s seeders ran for `tenant`. Recording twice is harmless.
    fn record<'a>(&'a self, tenant: &'a str, module: &'a str) -> BoxFuture<'a, BackendResult<()>>;
}

/// One module's seeder. It receives the tenant id and must be idempotent.
pub type SeederFn = Arc<dyn Fn(String) -> BoxFuture<'static, BackendResult<()>> + Send + Sync>;

/// Seeders keyed by module. A module without an entry has nothing to seed.
#[derive(Default, Clone)]
pub struct ModuleSeeders {
    seeders: BTreeMap<String, SeederFn>,
}

impl ModuleSeeders {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers the seeder of one module. Registering a key twice replaces the earlier entry.
    pub fn register(mut self, module: impl Into<String>, seeder: SeederFn) -> Self {
        self.seeders.insert(module.into(), seeder);
        self
    }

    /// Whether the module has a seeder.
    pub fn has(&self, module: &str) -> bool {
        self.seeders.contains_key(module)
    }

    async fn run(&self, tenant: &str, module: &str) -> BackendResult<()> {
        match self.seeders.get(module) {
            Some(seeder) => seeder(tenant.to_owned()).await,
            None => Ok(()),
        }
    }
}

/// What a seeding call did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedReport {
    /// Modules whose seeders ran now, in order.
    pub seeded: Vec<String>,
    /// Requested modules skipped because the ledger already had them.
    pub skipped: Vec<String>,
}

/// Runs the seeders of `modules` that the ledger does not list yet, then records each one.
///
/// A module is recorded only after its seeder succeeded. If a seeder fails the call returns the
/// error; earlier modules stay recorded and the failed one stays pending.
pub async fn seed_modules(
    ledger: &dyn SeedLedger,
    seeders: &ModuleSeeders,
    tenant: &str,
    modules: &[String],
) -> Result<SeedReport, BackendError> {
    let done = ledger.seeded(tenant).await?;
    let todo = modules_to_seed(modules, &done);
    for module in &todo {
        seeders.run(tenant, module).await?;
        ledger.record(tenant, module).await?;
    }
    let skipped = modules
        .iter()
        .filter(|m| !todo.contains(m))
        .cloned()
        .collect();
    Ok(SeedReport {
        seeded: todo,
        skipped,
    })
}

/// The first-enable hook: call it with the keys `TenantModules::enable` returned as newly enabled.
pub async fn on_modules_enabled(
    ledger: &dyn SeedLedger,
    seeders: &ModuleSeeders,
    tenant: &str,
    newly_enabled: &[String],
) -> Result<SeedReport, BackendError> {
    seed_modules(ledger, seeders, tenant, newly_enabled).await
}

#[cfg(test)]
mod tests;
