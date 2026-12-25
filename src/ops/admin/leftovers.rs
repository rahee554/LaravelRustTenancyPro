//! What an earlier tenant with the same id left outside its database.
//!
//! Most of a tenant goes with its database or, by foreign key, with its row in `tenants`. The rest
//! is found by the id alone: cache entries and locks, its maintenance entry, sign-in links, the
//! errors logged for it and what the console noted about it. A tenant created with the id of a
//! dropped one would take all of that over.
//!
//! It is removed when a tenant is **created**, not only when one is dropped: a drop can stop half
//! way, or be done by hand. The audit log, the reports of rollouts and the record of past
//! impersonations are history and stay.

use laravel::context::Context;
use laravel::db::{self, Values, col};

use crate::backend::{BackendError, BackendResult};
use crate::maintenance::{MaintenanceCache, MaintenanceScope, no_table, now_unix_seconds};
use crate::optional::optional;
use crate::request_path::{RequestPath, central_name};
use crate::tenant::TenantId;

/// Links that sign a person in, and who was impersonated when.
const SIGN_INS: &str = "tenancy_sign_ins";

/// Central tables with a `tenant_id` and no foreign key to `tenants`. An application has those of
/// the parts it uses.
const TABLES: [&str; 6] = [
    "tenancy_error_log",
    "tenancy_admin_facts",
    "tenancy_admin_suspensions",
    "tenancy_admin_deletions",
    "tenancy_admin_sizes",
    "tenancy_admin_size_latest",
];

fn refused(what: &str, error: &dyn std::fmt::Display) -> BackendError {
    tracing::error!(%error, "what an earlier tenant with the same id left was not removed: {what}");
    BackendError::new(format!(
        "what an earlier tenant with this id left could not be removed: {what}; the cause is in \
         the log"
    ))
}

/// Removes what an earlier tenant with the id `id` left outside its database: its cache entries
/// and locks, its maintenance entry, its unused sign-in links, and the errors and notes about it.
/// An impersonation of it that was never ended is ended; its record stays.
///
/// [`create_tenant`](super::create_tenant) does this before it finishes a tenant, so `tenant:create`
/// and the console do too, on every engine and with an application's own
/// [`TenantAdmin`](super::TenantAdmin). Code that makes a tenant without `create_tenant` calls it
/// before the tenant can serve. Never call it for a tenant that is in use.
///
/// # Errors
///
/// When the cache store or the central database cannot be reached. The tenant must not be used
/// then: it could read what belongs to the earlier one.
pub async fn clear_leftovers(id: &TenantId) -> BackendResult<()> {
    if Context::current().is_none() {
        return Ok(()); // no application, so no cache and no central database either
    }
    crate::cache::start_over(id)
        .await
        .map_err(|e| refused("cache entries (is the cache store reachable?)", &e))?;
    let cache = optional::<MaintenanceCache>()
        .await
        .map_err(|e| refused("the maintenance entry", &e))?;
    if let Some(cache) = cache {
        let scope = MaintenanceScope::Tenant(id.clone());
        cache
            .store()
            .remove(&scope)
            .await
            .map_err(|e| refused("the maintenance entry", &e))?;
        cache.invalidate();
    }
    // The tables come with the package's provider.
    let provider = optional::<RequestPath>().await;
    if provider.map_err(|e| refused("rows", &e))?.is_some() {
        rows(id).await.map_err(|e| refused("rows", &e))?;
    }
    Ok(())
}

async fn rows(id: &TenantId) -> laravel::Result<()> {
    let central = db::connection(&central_name().await?)?;
    for table in TABLES {
        let own = central
            .table(table)
            .filter(col("tenant_id").eq(id.as_str()));
        present(own.delete().await, table)?;
    }
    let own = central
        .table(SIGN_INS)
        .filter(col("tenant_id").eq(id.as_str()));
    let unused = own.clone().filter(col("consumed_at").is_null());
    present(unused.delete().await, SIGN_INS)?;
    let now = i64::try_from(now_unix_seconds()).unwrap_or(i64::MAX);
    let end = Values::new()
        .set("ended_at", now)
        .set("ended_by", "tenant created again");
    let open = own.filter(col("ended_at").is_null());
    present(open.update(end).await, SIGN_INS)
}

/// A table that does not exist has nothing left in it.
fn present(done: laravel::Result<u64>, table: &str) -> laravel::Result<()> {
    match done {
        Err(error) if no_table(&error, table) => Ok(()),
        done => done.map(drop),
    }
}
