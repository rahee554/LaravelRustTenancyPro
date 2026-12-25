//! The central records behind the operations: which connection they are on, who is in maintenance
//! and what is scheduled for deletion.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::central_console::demo;
use crate::central_console::state::unix_now;
use crate::maintenance::{
    MaintenanceCache, MaintenanceScope, MaintenanceSnapshot, MaintenanceStore as _,
    SqlMaintenanceStore,
};
use crate::ops::admin::TenantAdmin;
use crate::ops::delete::{DeletionSchedule, SqlDeletionSchedule};
use crate::ops::maintenance::{MaintenanceChange, end_maintenance, start_maintenance};
use crate::optional::optional;
use crate::registry::TenantRegistry;
use crate::tenant::TenantId;

/// The connection of the central tables: the demo's registry, or the application's default.
pub(super) async fn central() -> String {
    match demo::state().await {
        Some(_) => demo::CONNECTION.to_owned(),
        None => laravel::config().database.default.clone(),
    }
}

async fn maintenance_store() -> SqlMaintenanceStore {
    SqlMaintenanceStore::new(central().await)
}

/// Every maintenance entry, read now.
pub(super) async fn maintenance() -> Result<MaintenanceSnapshot, String> {
    let store = maintenance_store().await;
    store.load().await.map_err(|e| e.to_string())
}

/// The cache the tenants' requests ask: the demo's, or the one in the container.
async fn cache() -> Option<MaintenanceCache> {
    match demo::state().await {
        Some(demo) => Some(demo.maintenance.clone()),
        None => optional::<MaintenanceCache>()
            .await
            .ok()?
            .map(|c| (*c).clone()),
    }
}

/// Whether the tenant is in maintenance, from the cache its own requests use.
pub(super) async fn in_maintenance(id: &str) -> bool {
    let (Some(cache), Ok(id)) = (cache().await, TenantId::new(id)) else {
        return false;
    };
    matches!(cache.tenant(&id).await, Ok(Some(_)))
}

/// Starts maintenance, and makes this server see it at once.
pub(super) async fn start(
    scope: &MaintenanceScope,
    message: Option<String>,
    retry_after: Option<u64>,
    confirm: Option<&str>,
) -> Result<MaintenanceChange, String> {
    let admin = laravel::resolve::<dyn TenantAdmin>()
        .await
        .map_err(|e| e.to_string())?;
    let store = maintenance_store().await;
    let done = start_maintenance(
        &*admin,
        &store,
        scope,
        message,
        retry_after,
        confirm,
        unix_now(),
    )
    .await;
    forget_maintenance().await;
    done.map_err(|e| e.to_string())
}

/// Ends maintenance, and makes this server see it at once.
pub(super) async fn end(scope: &MaintenanceScope) -> Result<MaintenanceChange, String> {
    let done = end_maintenance(&maintenance_store().await, scope).await;
    forget_maintenance().await;
    done.map_err(|e| e.to_string())
}

async fn forget_maintenance() {
    if let Some(cache) = cache().await {
        cache.invalidate();
    }
}

/// Makes this server read the tenant's record again. `false`: the application registered no
/// `TenantRegistry`, so its servers may use the old record until their cache ends.
pub(super) async fn forget_tenant(id: &TenantId) -> bool {
    let registry = laravel::resolve::<TenantRegistry>().await;
    if let Ok(registry) = &registry {
        registry.invalidate_tenant(id);
    }
    registry.is_ok()
}

/// The application's deletion schedule, or the crate's table when it registered none.
pub(super) async fn schedule() -> Arc<dyn DeletionSchedule> {
    match laravel::resolve::<dyn DeletionSchedule>().await {
        Ok(schedule) => schedule.into(),
        Err(_) => Arc::new(SqlDeletionSchedule::new(central().await)),
    }
}

/// When each scheduled tenant may be deleted, in seconds since 1970.
pub(super) async fn deletions() -> Result<BTreeMap<String, u64>, String> {
    // Far enough to be after every schedule, and small enough for the signed column.
    let end_of_time = i64::MAX.unsigned_abs();
    let due = schedule().await.due(end_of_time).await;
    let due = due.map_err(|e| e.to_string())?;
    Ok(due
        .into_iter()
        .map(|d| (d.id.as_str().to_owned(), d.purge_after))
        .collect())
}
