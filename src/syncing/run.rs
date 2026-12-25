//! A sync over tenants: a [`RunEach`] whose task applies one resource.

use std::sync::Arc;

use laravel::db;

use super::apply::apply;
use super::counts::SyncOptions;
use super::resource::{SyncResource, SyncResources};
use crate::backend::{BackendResult, BoxFuture};
use crate::commands::tenant_run::ports::{Registered, registered};
use crate::maintenance::{MaintenanceStore, SqlMaintenanceStore};
use crate::queue::TenantJobRuntime;
use crate::run_each::{
    RunEach, RunFailure, RunReport, SqlTenantSource, TaskFailure, TenantRun, TenantSource,
};
use crate::tenant::TenantId;

/// Syncs the resource `name` into `tenants`, or into every tenant of the resource when empty.
/// Call it from central code, after the central change is committed. The report has one outcome
/// per tenant; inactive tenants and tenants in maintenance are skipped.
///
/// # Errors
///
/// When the resource is not registered, a tenant is not one of the resource's, or the run could
/// not start or broke off (also: called from inside a tenant). A single tenant's failure is in the
/// report, not an error.
pub async fn sync(
    name: &str,
    tenants: &[TenantId],
    options: SyncOptions,
) -> laravel::Result<RunReport> {
    let (resource, run) = prepare(name, tenants).await?;
    execute(&run, resource, options)
        .await
        .map_err(|failure| laravel::Error::msg(failure.to_string()))
}

/// The resource and the run over its tenants, from what the application registered.
pub(crate) async fn prepare(
    name: &str,
    tenants: &[TenantId],
) -> laravel::Result<(Arc<SyncResource>, RunEach)> {
    let resources = registered::<SyncResources>().await?;
    let Some(resource) = resources.as_ref().and_then(|r| r.get(name)).cloned() else {
        let known: Vec<&str> = resources.iter().flat_map(|r| r.names()).collect();
        let known = if known.is_empty() {
            "none is registered".to_owned()
        } else {
            known.join(", ")
        };
        return Err(laravel::Error::msg(format!(
            "refusing: `{}` is not a registered sync resource. Registered: {known}",
            name.escape_default()
        )));
    };
    if let Some(allowed) = &resource.tenants
        && let Some(other) = tenants.iter().find(|id| !allowed.contains(*id))
    {
        return Err(laravel::Error::msg(format!(
            "refusing: tenant `{other}` is not a target of `{name}`"
        )));
    }
    let runtime = laravel::resolve::<TenantJobRuntime>().await?;
    let central = laravel::config().database.default.clone();
    let source: Arc<dyn TenantSource> = match &resource.tenants {
        Some(listed) => Arc::new(Listed(listed.iter().cloned().collect())),
        None => match registered::<dyn TenantSource>().await? {
            Some(source) => Arc::new(Registered(source)),
            None => Arc::new(SqlTenantSource::new(central.clone())),
        },
    };
    let maintenance: Arc<dyn MaintenanceStore> = match registered::<dyn MaintenanceStore>().await? {
        Some(store) => Arc::new(Registered(store)),
        None => Arc::new(SqlMaintenanceStore::new(central)),
    };
    let mut run = RunEach::new((*runtime).clone(), source).with_maintenance(maintenance);
    if !tenants.is_empty() {
        run = run.only(tenants.iter().cloned());
    }
    Ok((resource, run))
}

/// Runs the sync. Each tenant's line holds its counts.
pub(crate) async fn execute(
    run: &RunEach,
    resource: Arc<SyncResource>,
    options: SyncOptions,
) -> Result<RunReport, RunFailure> {
    let central: Arc<str> = laravel::config().database.default.as_str().into();
    run.run(move |tenant| one(tenant, Arc::clone(&resource), Arc::clone(&central), options))
        .await
}

async fn one(
    tenant: TenantRun,
    resource: Arc<SyncResource>,
    central: Arc<str>,
    options: SyncOptions,
) -> Result<(), TaskFailure> {
    let central = db::connection(&central)?;
    let target = db::connection(tenant.connection_name())?;
    let id = tenant.context().tenant().id.clone();
    let counts = apply(&resource, &central, &target, id.as_str(), options)
        .await
        .map_err(|refused| TaskFailure::new(refused.0))?;
    if counts.conflicts > 0 {
        return Err(TaskFailure::new(format!(
            "{} rows the sync did not write are in the way ({counts})",
            counts.conflicts
        )));
    }
    let prefix = if options.dry_run { "would be: " } else { "" };
    tenant.line(format!("{prefix}{counts}"));
    Ok(())
}

/// The tenants a resource names, as a source: one that is unknown fails alone.
struct Listed(Vec<TenantId>);

impl TenantSource for Listed {
    fn page<'a>(
        &'a self,
        after: Option<&'a str>,
        limit: usize,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            // The list comes from a sorted set.
            Ok(self
                .0
                .iter()
                .map(TenantId::as_str)
                .filter(|id| after.is_none_or(|after| *id > after))
                .take(limit)
                .map(str::to_owned)
                .collect())
        })
    }
}
