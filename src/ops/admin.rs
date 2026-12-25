//! The logic behind `tenant:create`, `tenant:list`, `tenant:show`, `tenant:drop` and
//! `tenant:migrate-status`, independent of the framework.
//!
//! The application implements [`TenantAdmin`] (it owns the central `tenants` table and decides how
//! a database is provisioned). Every function here validates first and calls the port only after
//! all checks pass, so a refusal never writes.

mod create_step;
mod error;
#[cfg(feature = "laravel")]
mod leftovers;
#[cfg(feature = "laravel")]
pub(crate) mod lookup;
mod port;
mod provision;
#[cfg(feature = "admin-console")]
mod rename;
#[cfg(any(feature = "postgres", all(feature = "sqlite", feature = "laravel")))]
pub(crate) mod rows;
mod same_server;
mod status;

pub use create_step::CreateStep;
pub(crate) use create_step::StepReport;
pub use error::AdminError;
#[cfg(feature = "laravel")]
pub use leftovers::clear_leftovers;
pub use port::{DomainInsert, DomainSet, DueDrop, NewTenant, TenantAdmin, TenantSummary};
pub use provision::create_tenant;
pub(crate) use provision::{Wanted, create_tenant_reported};
#[cfg(feature = "admin-console")]
pub(crate) use rename::rename_tenant;
#[cfg(feature = "laravel")]
pub use status::set_status;
pub use status::{
    CentralTenants, StatusPlan, StoredStatus, parse_status, plan_status_change, transition_for,
};

use crate::backend::TenancyBackend;
use crate::ops::{CheckEntry, check};
use crate::plan::Target;
use crate::tenant::{DatabaseName, TenantId, TenantStatus};

/// Output lines for one tenant. Never contains a credential.
pub fn summary_lines(s: &TenantSummary) -> Vec<String> {
    let domains = if s.domains.is_empty() {
        "none".to_owned()
    } else {
        s.domains.join(", ")
    };
    vec![
        format!("Tenant: {}", s.id),
        format!("Status: {}", status_name(s.status)),
        format!("Domains: {domains}"),
        format!("Database host: {}", s.host),
        format!("Database name: {}", s.database.as_str()),
    ]
}

/// The status as the `tenants.status` column spells it.
pub fn status_name(status: TenantStatus) -> &'static str {
    match status {
        TenantStatus::Active => "active",
        TenantStatus::Inactive => "inactive",
        TenantStatus::Suspended => "suspended",
        TenantStatus::Blocked => "blocked",
    }
}

pub(super) fn is_central(admin: &dyn TenantAdmin, name: &DatabaseName) -> bool {
    name.as_str().eq_ignore_ascii_case(admin.central_database())
}

/// `tenant:list`: every tenant, sorted by id.
pub async fn list_tenants(admin: &dyn TenantAdmin) -> Result<Vec<TenantSummary>, AdminError> {
    let mut all = admin.list().await?;
    all.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(all)
}

/// `tenant:show`: one tenant. An unknown id is an error.
pub async fn show_tenant(admin: &dyn TenantAdmin, id: &str) -> Result<TenantSummary, AdminError> {
    let id = TenantId::new(id)?;
    admin
        .find(&id)
        .await?
        .ok_or_else(|| AdminError::Unknown(id.to_string()))
}

/// Drops a tenant's own database at once and makes no backup: `tenant:drop --now --no-backup`.
/// [`drop_now`](crate::ops::delete::drop_now) runs a hook, such as a backup, first. Every refusal happens before the port is called.
///
/// Requires `confirm` to equal the tenant id exactly, an existing tenant that is not active, and a
/// database name that is not the central one.
///
/// After a drop that removed the record it sends [`TenantDropped`](crate::lifecycle::TenantDropped) (id and
/// the status the tenant had when dropped) through `lifecycle::fire` (`laravel` feature only).
/// It does not touch the request cache: the [`TenantRegistry`](crate::registry::TenantRegistry)
/// lives in the application's resolution middleware, so the caller must call
/// `registry().invalidate_tenant(&id)` on it after this returns `Ok`.
pub async fn drop_tenant(
    admin: &dyn TenantAdmin,
    id: &str,
    confirm: Option<&str>,
) -> Result<TenantId, AdminError> {
    let tenant = droppable(admin, id, confirm).await?;
    drop_checked(admin, &tenant).await?;
    Ok(tenant.id)
}

/// The checks of [`drop_tenant`], and the tenant that passed them. Writes nothing.
pub(crate) async fn droppable(
    admin: &dyn TenantAdmin,
    id: &str,
    confirm: Option<&str>,
) -> Result<TenantSummary, AdminError> {
    let id = TenantId::new(id)?;
    if confirm != Some(id.as_str()) {
        return Err(AdminError::ConfirmationRequired(id.to_string()));
    }
    let tenant = admin
        .find(&id)
        .await?
        .ok_or_else(|| AdminError::Unknown(id.to_string()))?;
    if tenant.status.is_servable() {
        return Err(AdminError::Active(id.to_string()));
    }
    if is_central(admin, &tenant.database) {
        return Err(AdminError::DatabaseInUse(
            tenant.database.as_str().to_owned(),
        ));
    }
    Ok(tenant)
}

/// Drops a tenant that passed [`droppable`], and tells the application.
pub(crate) async fn drop_checked(
    admin: &dyn TenantAdmin,
    tenant: &TenantSummary,
) -> Result<(), AdminError> {
    if !admin.drop_tenant(&tenant.id, &tenant.database).await? {
        return Ok(()); // another run removed it meanwhile and sent the event
    }
    #[cfg(feature = "laravel")]
    let _ = crate::lifecycle::fire(crate::lifecycle::TenantDropped::new(
        &tenant.id,
        tenant.status,
    ))
    .await;
    Ok(())
}

/// The command that removes a tenant whose creation, or whose deletion, stopped half way. There is
/// no backup to make of it: its database may be gone or half made.
pub(crate) fn give_up_command(id: &str) -> String {
    format!("tenant:drop {id} --confirm={id} --now --no-backup")
}

/// `tenant:migrate-status`: read-only, reusing [`check`]. With an id it reports that tenant (an
/// unknown id is an error); without one, every tenant. The central database is not included.
pub async fn migrate_status(
    backend: &dyn TenancyBackend,
    id: Option<&str>,
) -> Result<Vec<CheckEntry>, AdminError> {
    let wanted = id.map(TenantId::new).transpose()?;
    let entries = check(backend, None).await.map_err(AdminError::Ops)?;
    let tenants: Vec<CheckEntry> = entries
        .into_iter()
        .filter(|e| match (&e.target, &wanted) {
            (Target::Central, _) => false,
            (Target::Tenant(t), Some(w)) => t == w.as_str(),
            (Target::Tenant(_), None) => true,
        })
        .collect();
    if let Some(w) = wanted
        && tenants.is_empty()
    {
        return Err(AdminError::Unknown(w.to_string()));
    }
    Ok(tenants)
}
