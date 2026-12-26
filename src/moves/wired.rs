//! What the application must have registered before a tenant may move: a request path that stops
//! visitors of a tenant in maintenance, and code that migrates and drops tenants on the new
//! engine. Asked before anything is made.
//!
//! A command runs in a process of its own, so it cannot see what the web servers do. It asks what
//! this application registers, and a web server of the same release registers the same.

use std::time::Duration;

use super::error::{MoveError, MoveResult};
use crate::backend::TenancyBackend;
use crate::maintenance::{MaintenanceCache, MaintenanceScope};
use crate::ops::admin::TenantAdmin;
use crate::optional::optional;
use crate::pool::ConnectionEngine;
use crate::request_path::unwired;

fn unusable(error: laravel::Error) -> MoveError {
    MoveError::failed(error.to_string())
}

/// The cache the request path asks about maintenance.
///
/// # Errors
///
/// [`MoveError::Refused`] when it asks none; the text has the line that is missing.
pub(super) async fn maintenance(central: &str) -> MoveResult<MaintenanceCache> {
    let not_stopped = |why: &str| {
        MoveError::refused(format!(
            "visitors are not stopped while a tenant's data moves, so what they save could be \
             lost. {why}"
        ))
    };
    if let Some(why) = unwired().await.map_err(unusable)? {
        return Err(not_stopped(why));
    }
    let cache = optional::<MaintenanceCache>().await.map_err(unusable)?;
    let cache = cache.ok_or_else(|| {
        not_stopped("Register the maintenance cache of the tenant routes in with_services.")
    })?;
    let cache = (*cache).clone();
    if !cache.store().knows_moves() {
        return Err(MoveError::refused(format!(
            "the maintenance store of the request path does not say which tenants moved, so a \
             server could go on using the old database. Give InitializeTenancy this one instead, or \
             none: .with_maintenance(MaintenanceCache::with_default_ttl(Arc::new(\
             SqlMaintenanceStore::new(\"{central}\"))))"
        )));
    }
    Ok(cache)
}

/// Refuses a wait that ends while a server may still use the maintenance table as it was before.
pub(super) fn drain_is_enough(cache: &MaintenanceCache, drain: Duration) -> MoveResult {
    let lifetime = cache.lifetime();
    if drain > lifetime {
        return Ok(());
    }
    Err(MoveError::refused(format!(
        "a server learns within {} seconds that the tenant is in maintenance, and the move would \
         begin after {}; use a longer --drain",
        lifetime.as_secs_f32(),
        drain.as_secs_f32()
    )))
}

/// Refuses when the request path does not see the entry of `scope` that was just written: it
/// reads another table.
pub(super) async fn sees(cache: &MaintenanceCache, scope: &MaintenanceScope) -> MoveResult {
    if cache.store().load().await?.get(scope).is_some() {
        return Ok(());
    }
    Err(MoveError::refused(
        "the request path does not see the maintenance entry of this move; its \
         SqlMaintenanceStore must use the central connection of the tenancy stack",
    ))
}

/// Refuses when the tenant could not be migrated or dropped any more once it is on `engine`.
pub(super) async fn serves(engine: ConnectionEngine) -> MoveResult {
    let backend = optional::<dyn TenancyBackend>().await.map_err(unusable)?;
    if !backend.is_some_and(|backend| backend.serves(engine)) {
        return Err(MoveError::refused(format!(
            "the registered TenancyBackend does not migrate tenants on `{engine}`, so \
             tenant:migrate would fail after this; register a stack that does (MysqlTenancy, \
             TenancyModules::with_backend, or PostgresTenancy, which also serves SQLite and goes \
             in_front_of(&mysql)); a backend of your own answers TenancyBackend::serves"
        )));
    }
    let admin = optional::<dyn TenantAdmin>().await.map_err(unusable)?;
    if admin.is_some_and(|admin| admin.serves(engine)) {
        return Ok(());
    }
    Err(MoveError::refused(format!(
        "no registered TenantAdmin drops tenants on `{engine}`, so tenant:drop would \
         fail after this; register a stack that does (MysqlTenancy or PostgresTenancy, which also \
         serves SQLite files when the central tables are on the default connection); an admin of \
         your own answers TenantAdmin::serves"
    )))
}

#[cfg(test)]
#[path = "wired_tests.rs"]
mod tests;
