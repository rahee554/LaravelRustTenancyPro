//! Entering a tenant from central code.

use std::future::Future;
use std::sync::Arc;

use laravel::context::Context;
use laravel::db;
use laravel_core::context::Internals as _;

use super::hold::lend;
use super::state::{NoTenant, marker, may_enter};
use crate::logging::bind_tenant;
use crate::middleware::TenantContext;
use crate::pool::{PoolLease, ReadTime};
use crate::queue::{
    JobPolicy, JobRefusal, TenantJobRuntime, TenantStamp, restore_tenant, stamp_dispatch,
};
use crate::run_each::{NoLease, lease_waiting};
use crate::tenant::TenantId;

/// Runs `work` in the tenant `id`, from code that is in no tenant: a command, a scheduled task, a
/// job's `failed` hook, or a chain or batch callback.
///
/// The tenant is loaded again each time through the registered [`TenantJobRuntime`], and only an
/// active tenant is entered. `work` is called with the tenant on the tenant's connection, so what it
/// does before its first `.await` is in the tenant too. Jobs it dispatches run for the tenant, and
/// log lines carry the tenant's id. A full pool budget is waited for, two seconds at most, and a tenant
/// that moves to another database meanwhile is loaded again.
///
/// The caller's own state never changes, so there is nothing to restore after an error, a panic or
/// a cancelled call. In the tenant there is no request: URL helpers start with `APP_URL`.
///
/// ```ignore
/// #[job(tries = 5)]
/// impl SendInvoice {
///     fn middleware(&self) -> impl IntoMiddleware {
///         TenantJob
///     }
///
///     async fn handle(self) -> laravel::Result<()> { /* ... */ }
///
///     // The framework runs this hook without `TenantJob`, so it is in no tenant yet.
///     async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
///         let tenant = tenancy::marked_tenant()?;
///         tenancy::within_tenant(&tenant, |_| async move { mark_as_failed(self.id).await }).await?
///     }
/// }
/// ```
///
/// To go over many tenants use [`RunEach`](crate::run_each::RunEach).
///
/// # Errors
///
/// [`NoTenant`] when the tenant is unknown, not active or cannot be opened, when the caller is in
/// another tenant, and outside the application. `work` was not called then. The error of `work`
/// itself is in the inner value.
pub async fn within_tenant<F, Fut>(id: &TenantId, work: F) -> Result<Fut::Output, NoTenant>
where
    F: FnOnce(TenantContext) -> Fut,
    Fut: Future,
{
    let caller = Context::current().ok_or(NoTenant::OutsideApplication)?;
    may_enter(
        id,
        marker()?.as_deref(),
        &db::manager().default_connection_name(),
    )?;
    // A new context has no `using_connection` of the caller, so the loader runs on the
    // application's own default connection, as it does in the queue worker.
    let (tenant, lease) = caller.fresh().scope(open(id)).await?;
    let context = enter(&caller, &tenant, &lease).await?;
    // `work` is called inside the scope, never on the caller's connection.
    let output = context.run_work(async move { work(tenant).await }).await;
    drop(lease);
    Ok(output)
}

/// Loads the tenant, checks it and leases its pool.
async fn open(id: &TenantId) -> Result<(TenantContext, Arc<PoolLease>), NoTenant> {
    let runtime = laravel::resolve::<TenantJobRuntime>()
        .await
        .map_err(|_| NoTenant::Unavailable("the tenant job runtime is not registered"))?;
    let stamp = TenantStamp::from_payload(Some(id.as_str())).map_err(|_| NoTenant::Invalid)?;
    let (loaded, read) = ReadTime::of(|| runtime.loader().load(id)).await;
    let loaded = loaded.map_err(|error| {
        let cause = laravel::Error::msg(error.to_string());
        crate::errorlog::for_tenant(id.as_str(), || laravel::report(cause));
        NoTenant::Unavailable("the tenant could not be loaded")
    })?;
    // The resolution path checks the id and the status of what the loader returned.
    let tenant = restore_tenant(&stamp, JobPolicy::default(), |_| async move {
        Ok::<_, ()>(loaded)
    })
    .await
    .map_err(|refusal| match refusal {
        JobRefusal::UnservableTenant(id, _) => NoTenant::NotServable(id),
        _ => NoTenant::Unknown(id.clone()),
    })?
    .read_at(read);
    let (tenant, lease) =
        lease_waiting(&runtime, tenant)
            .await
            .map_err(|refusal| match refusal {
                NoLease::NotServable(_) => NoTenant::NotServable(id.clone()),
                NoLease::Failed(message) => NoTenant::Unavailable(message),
            })?;
    Ok((tenant, Arc::new(lease)))
}

/// A context of the tenant's own: a copy of the caller's values with this tenant's marker, and
/// the tenant's connection as the default.
async fn enter(
    caller: &Context,
    tenant: &TenantContext,
    lease: &Arc<PoolLease>,
) -> Result<Context, NoTenant> {
    let own = caller.fresh();
    own.restore_values(caller.values());
    own.scope(async {
        stamp_dispatch(tenant);
        bind_tenant(Some(tenant));
        lend(lease);
        // `Context::current` captures the default connection it is called under.
        db::using_connection(lease.connection_name(), async { Context::current() }).await
    })
    .await
    .ok_or(NoTenant::OutsideApplication)
}
