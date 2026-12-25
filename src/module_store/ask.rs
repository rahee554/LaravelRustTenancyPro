//! "Does this tenant have the module?", for the application's own code.

use laravel::container::resolve;

use crate::commands::TenantModuleStore;
use crate::modules::TenantModules;
use crate::tenancy::current_tenant;
use crate::tenant::TenantId;

/// The modules of the tenant the running code is in: a request, a job, or `within_tenant`. Outside
/// a tenant it is an error.
///
/// ```ignore
/// if current_modules().await?.allows("pharmacy") { /* the column `expires_on` is there */ }
/// ```
///
/// A module that was turned on a moment ago may still wait for its migrations. Each call reads the
/// central database.
pub async fn current_modules() -> laravel::Result<TenantModules> {
    modules_of(&current_tenant().map_err(|error| laravel::Error::msg(error.to_string()))?).await
}

/// The modules of one tenant, with what they need. An unknown tenant, and one with a module the
/// application no longer has, is an error.
pub async fn modules_of(tenant: &TenantId) -> laravel::Result<TenantModules> {
    let failed = |error: &dyn std::fmt::Display| laravel::Error::msg(error.to_string());
    let store = resolve::<dyn TenantModuleStore>().await?;
    let stored = store.stored(tenant).await.map_err(|error| failed(&error))?;
    let stored = stored.ok_or_else(|| laravel::Error::msg(format!("unknown tenant `{tenant}`")))?;
    TenantModules::from_selection(store.catalog(), stored.iter().map(String::as_str))
        .map_err(|error| failed(&error))
}
