//! The modules a new tenant starts with, for `tenant:create` and the console's form. Runs after
//! the create steps: the rows are stored, then the migrations they bring are run.

use laravel::container::resolve;

use crate::backend::TenancyBackend;
use crate::commands::TenantModuleStore;
use crate::module_rules::{Change, for_new};
use crate::ops::pending_of;
use crate::optional::optional;
use crate::plan::Target;
use crate::tenant::TenantId;

/// Turns on `chosen` (the ticked set of the rules when `None`) for the new tenant `id`. Returns
/// the modules; empty when the application registers none. The error is a sentence.
pub(crate) async fn start_modules(
    id: &TenantId,
    chosen: Option<&[String]>,
    by: &str,
) -> Result<Vec<String>, String> {
    let unread = |_| "The tenant was created, but its modules could not be read.".to_owned();
    let Some(store) = optional::<dyn TenantModuleStore>().await.map_err(unread)? else {
        return Ok(Vec::new());
    };
    let rules = store.rules().await.map_err(|_| {
        "The tenant was created, but the module rules could not be read.".to_owned()
    })?;
    let modules = for_new(store.catalog(), &rules, chosen)
        .map_err(|why| format!("The tenant was created, but no module was turned on: {why}."))?;
    for module in &modules {
        let change = Change::On(module.clone());
        if !matches!(store.change(id, &change, by).await, Ok(Some(Ok(_)))) {
            return Err(format!(
                "The tenant was created, but `{module}` could not be turned on: do it on its \
                 Modules page or with `tenant:module:enable`."
            ));
        }
    }
    if modules.is_empty() {
        return Ok(modules);
    }
    let not_run = || {
        "The tenant was created and its modules are on, but their migrations did not run: \
         migrate the tenant."
            .to_owned()
    };
    if let Ok(backend) = resolve::<dyn TenancyBackend>().await {
        let target = Target::Tenant(id.as_str().to_owned());
        let pending = pending_of(&*backend, &target)
            .await
            .map_err(|_| not_run())?
            .pending;
        if !pending.is_empty() {
            backend
                .apply_migrations(&target, &pending)
                .await
                .map_err(|_| not_run())?;
        }
    }
    Ok(modules)
}
