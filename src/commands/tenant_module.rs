//! Console commands `tenant:module:enable` and `tenant:module:disable` (D-003).
//!
//! The application registers a [`TenantModuleStore`] with
//! `Registrar::instance_as::<dyn TenantModuleStore>`; `MysqlBackend` implements it, over the
//! central `tenant_modules` table. Without one a command fails and writes nothing. The catalog
//! rules are applied before anything is written. Neither command migrates or seeds: run
//! `tenant:migrate` and `tenant:seed` after enabling a module. Disabling never drops module data.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use crate::backend::{BackendResult, BoxFuture};
use crate::modules::{CORE, ModuleCatalog, TenantModules};
use crate::tenant::TenantId;

/// Where a tenant's enabled modules are stored. Core is implicit and is never stored.
///
/// Unlike [`ModuleStore`](crate::assignments::ModuleStore) it takes a tenant id, not a
/// `TenantScope`: an operator enables modules before the tenant is active.
pub trait TenantModuleStore: Send + Sync {
    /// The catalog every change is checked against.
    fn catalog(&self) -> &ModuleCatalog;

    /// The stored module keys of `tenant`, or `None` when there is no such tenant.
    fn stored<'a>(
        &'a self,
        tenant: &'a TenantId,
    ) -> BoxFuture<'a, BackendResult<Option<Vec<String>>>>;

    /// Stores `modules` for the tenant, in order. A key that is already stored is left as it is.
    fn insert<'a>(
        &'a self,
        tenant: &'a TenantId,
        modules: &'a [String],
        enabled_by: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>>;

    /// Removes the stored row of one module.
    fn remove<'a>(
        &'a self,
        tenant: &'a TenantId,
        module: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>>;
}

fn failure(err: impl std::fmt::Display) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

/// The tenant's id and enabled modules; an unknown tenant is an error.
async fn load(
    store: &dyn TenantModuleStore,
    id: &str,
) -> laravel::Result<(TenantId, TenantModules)> {
    let id = TenantId::new(id).map_err(failure)?;
    let stored = store
        .stored(&id)
        .await
        .map_err(failure)?
        .ok_or_else(|| failure(format!("unknown tenant {}", id.as_str())))?;
    let modules = TenantModules::from_selection(store.catalog(), stored.iter().map(String::as_str))
        .map_err(failure)?;
    Ok((id, modules))
}

/// Enable a module, and the modules it requires, for one tenant. Safe to repeat.
#[derive(clap::Parser)]
#[command(name = "tenant:module:enable")]
struct ModuleEnable {
    /// The tenant id.
    id: String,
    /// The module key.
    module: String,
    /// Recorded in `tenant_modules.enabled_by`.
    #[arg(long, default_value = "console")]
    by: String,
}

#[laravel::console::command]
impl ModuleEnable {
    async fn handle(
        self,
        store: Inject<dyn TenantModuleStore>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let (id, mut modules) = load(&*store, &self.id).await?;
        let added = modules
            .enable(store.catalog(), &self.module)
            .map_err(failure)?;
        if added.is_empty() {
            console.line(format!(
                "Module {} is already enabled for {}; nothing changed.",
                self.module, self.id
            ));
            return Ok(());
        }
        store.insert(&id, &added, &self.by).await.map_err(failure)?;
        console.line(format!("Enabled for {}: {}", self.id, added.join(", ")));
        console.line("Next: run tenant:migrate, then tenant:seed for a module with a seeder.");
        Ok(())
    }
}

/// Disable a module for one tenant. Refused while another enabled module requires it. Module
/// data is kept.
#[derive(clap::Parser)]
#[command(name = "tenant:module:disable")]
struct ModuleDisable {
    /// The tenant id.
    id: String,
    /// The module key.
    module: String,
}

#[laravel::console::command]
impl ModuleDisable {
    async fn handle(
        self,
        store: Inject<dyn TenantModuleStore>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        if self.module == CORE {
            return Err(failure("the core module cannot be disabled"));
        }
        let (id, mut modules) = load(&*store, &self.id).await?;
        if modules
            .disable(store.catalog(), &self.module)
            .map_err(failure)?
        {
            store.remove(&id, &self.module).await.map_err(failure)?;
            console.line(format!(
                "Disabled {} for {}. Its data is kept.",
                self.module, self.id
            ));
        } else {
            console.line(format!(
                "Module {} is not enabled for {}; nothing changed.",
                self.module, self.id
            ));
        }
        Ok(())
    }
}

/// Registers `tenant:module:enable` and `tenant:module:disable`.
pub fn register(app: &mut Registrar) {
    app.commands().add::<ModuleEnable>().add::<ModuleDisable>();
}

#[cfg(test)]
mod tests;
