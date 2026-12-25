//! Console commands `tenant:module:enable` and `tenant:module:disable` (D-003); `tenant:module:rules`
//! is in `tenant_module/rules.rs`.
//!
//! The application registers a [`TenantModuleStore`] with
//! `Registrar::instance_as::<dyn TenantModuleStore>`; `MysqlBackend` implements it, over the
//! central `tenant_modules` table. Without one a command fails and writes nothing. The catalog
//! rules are applied before anything is written. Neither command migrates or seeds: run
//! `tenant:migrate` and `tenant:seed` after enabling a module. Disabling never drops module data.

use std::collections::BTreeMap;

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use crate::backend::{BackendResult, BoxFuture};
use crate::module_rules::{Change, Diff, Refusal, Rules};
use crate::module_types::{TenantProfile, TypeChange, TypeOrder};
use crate::modules::ModuleCatalog;
use crate::tenant::TenantId;

mod check;
mod kind;
mod plan;
mod rules;
mod show;

/// A tenant's id with the key of one of its modules.
pub(crate) type TenantModule = (String, String);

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

    /// Checks `change` against the catalog and the rules and writes it. `None` when there is no
    /// such tenant. The crate's stores do both in one transaction; this default does not.
    fn change<'a>(
        &'a self,
        tenant: &'a TenantId,
        change: &'a Change,
        by: &'a str,
    ) -> BoxFuture<'a, BackendResult<Option<Result<Diff, Refusal>>>> {
        Box::pin(crate::module_store::change_unlocked(
            self, tenant, change, by,
        ))
    }

    /// The stored rules for tenants. A store that keeps none has none.
    fn rules(&self) -> BoxFuture<'_, BackendResult<Rules>> {
        Box::pin(async { Ok(Rules::default()) })
    }

    /// How often the rules were saved.
    fn rules_revision(&self) -> BoxFuture<'_, BackendResult<u64>> {
        Box::pin(async { Ok(0) })
    }

    /// Replaces the stored rules, if they are still at `revision`; `false` when they are not.
    fn save_rules<'a>(
        &'a self,
        rules: &'a Rules,
        by: &'a str,
        revision: u64,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        let _ = (rules, by, revision);
        Box::pin(async {
            Err(crate::backend::BackendError::new(
                "this module store keeps no rules",
            ))
        })
    }

    /// Every stored (tenant, module) pair; `None` when the store cannot list them.
    fn everyone(&self) -> BoxFuture<'_, BackendResult<Option<Vec<TenantModule>>>> {
        Box::pin(async { Ok(None) })
    }

    /// The tenant's type and exceptions. A store that keeps none has none.
    fn profile<'a>(&'a self, tenant: &'a TenantId) -> BoxFuture<'a, BackendResult<TenantProfile>> {
        let _ = tenant;
        Box::pin(async { Ok(TenantProfile::default()) })
    }

    /// The type and exceptions of every tenant that has some.
    fn profiles(&self) -> BoxFuture<'_, BackendResult<BTreeMap<String, TenantProfile>>> {
        Box::pin(async { Ok(BTreeMap::new()) })
    }

    /// Checks and writes a tenant's type with the modules it brings. It turns none off. `None`
    /// when there is no such tenant.
    fn set_type<'a>(
        &'a self,
        tenant: &'a TenantId,
        order: &'a TypeOrder,
        by: &'a str,
    ) -> BoxFuture<'a, BackendResult<Option<Result<TypeChange, Refusal>>>> {
        let _ = (tenant, order, by);
        Box::pin(async {
            Err(crate::backend::BackendError::new(
                "this module store keeps no tenant types",
            ))
        })
    }
}

fn failure(err: impl std::fmt::Display) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

/// Makes the change; an unknown tenant and a refusal are errors.
async fn apply(
    store: &dyn TenantModuleStore,
    id: &str,
    change: Change,
    by: &str,
) -> laravel::Result<Diff> {
    let id = TenantId::new(id).map_err(failure)?;
    store
        .change(&id, &change, by)
        .await
        .map_err(failure)?
        .ok_or_else(|| failure(format!("unknown tenant {}", id.as_str())))?
        .map_err(failure)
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
        let change = Change::On(self.module.clone());
        let added = apply(&*store, &self.id, change, &self.by).await?.added;
        if added.is_empty() {
            console.line(format!(
                "Module {} is already enabled for {}; nothing changed.",
                self.module, self.id
            ));
            return Ok(());
        }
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
        let change = Change::Off(self.module.clone());
        if !apply(&*store, &self.id, change, "console")
            .await?
            .removed
            .is_empty()
        {
            console.line(format!(
                "Disabled {} for {}. Its data is kept.",
                self.module, self.id
            ));
        } else {
            console.line(format!(
                "Module {} is not enabled for {}; nothing changed.",
                self.module, self.id
            ));
            console.line("It stays off when the tenant's type is applied.");
        }
        Ok(())
    }
}

/// Registers the `tenant:module:*` commands.
pub fn register(app: &mut Registrar) {
    app.commands().add::<ModuleEnable>().add::<ModuleDisable>();
    rules::register(app);
    check::register(app);
    kind::register(app);
    plan::register(app);
    show::register(app);
}

#[cfg(test)]
mod tests;
