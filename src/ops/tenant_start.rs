//! The modules a new tenant starts with, for `tenant:create` and the console's form. Runs after
//! the create steps: the rows are stored, then the migrations they bring are run.

use laravel::container::resolve;

use crate::backend::TenancyBackend;
use crate::commands::TenantModuleStore;
use crate::module_rules::{Change, for_new};
use crate::module_types::TypeOrder;
use crate::ops::pending_of;
use crate::optional::optional;
use crate::plan::Target;
use crate::tenant::TenantId;

/// Turns on `chosen` (the ticked set of the rules when `None`) for the new tenant `id`. Returns
/// the modules; empty when the application registers none. The error is a sentence.
#[cfg(all(test, feature = "admin-console", feature = "sqlite"))]
pub(crate) async fn start_modules(
    id: &TenantId,
    chosen: Option<&[String]>,
    by: &str,
) -> Result<Vec<String>, String> {
    start_typed(id, None, chosen, by).await
}

/// Whether a new tenant may have this type. The error is a sentence.
pub(crate) async fn known_type(type_key: &str) -> Result<(), String> {
    let store = optional::<dyn TenantModuleStore>()
        .await
        .map_err(|_| "The application's modules could not be read.".to_owned())?;
    let types = store.as_ref().map(|store| store.catalog().types());
    let Some(types) = types.filter(|types| !types.is_empty()) else {
        return Err("The application has no tenant types; add them to its module file.".to_owned());
    };
    if types.get(type_key).is_some() {
        return Ok(());
    }
    let known: Vec<&str> = types.iter().map(|(key, _)| key).collect();
    Err(format!(
        "There is no tenant type `{}`. Use one of: {}.",
        type_key.escape_debug(),
        known.join(", ")
    ))
}

/// Turns on the modules of the new tenant `id`, of the type `type_key`. Without `chosen` it gets what
/// the type gives and what every tenant has; with it exactly those, and the rest of the type is kept as an exception.
pub(crate) async fn start_typed(
    id: &TenantId,
    type_key: Option<&str>,
    chosen: Option<&[String]>,
    by: &str,
) -> Result<Vec<String>, String> {
    let unread = |_| "The tenant was created, but its modules could not be read.".to_owned();
    let Some(store) = optional::<dyn TenantModuleStore>().await.map_err(unread)? else {
        return Ok(Vec::new());
    };
    let modules = match type_key {
        Some(key) => {
            let order = TypeOrder {
                type_key: key.to_owned(),
                modules: chosen.map(<[String]>::to_vec),
                expected: None,
            };
            match store.set_type(id, &order, by).await {
                Ok(Some(Ok(change))) => change.added,
                Ok(Some(Err(why))) => {
                    return Err(format!(
                        "The tenant was created, but it has no type and no modules: {why}."
                    ));
                }
                Ok(None) | Err(_) => {
                    return Err(
                        "The tenant was created, but its type could not be stored: set it \
                                with `tenant:module:type`."
                            .to_owned(),
                    );
                }
            }
        }
        None => turn_on(&*store, id, chosen, by).await?,
    };
    if modules.is_empty() {
        return Ok(modules);
    }
    migrate(id).await?;
    Ok(modules)
}

/// Turns on the chosen modules, or the ticked ones, one after the other.
async fn turn_on(
    store: &dyn TenantModuleStore,
    id: &TenantId,
    chosen: Option<&[String]>,
    by: &str,
) -> Result<Vec<String>, String> {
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
    Ok(modules)
}

async fn migrate(id: &TenantId) -> Result<(), String> {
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
    Ok(())
}
