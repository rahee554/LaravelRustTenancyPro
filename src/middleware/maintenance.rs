//! The maintenance answers (see [`crate::maintenance`]), and [`CentralMaintenance`], the middleware
//! the central application puts on its own routes.
//!
//! With `TenancyServiceProvider` every address of a tenant in maintenance leads to its
//! `/maintenance` page (`front`, `page`). Behind it, and in an application that uses the
//! middleware without the provider, the tenant's routes refuse by themselves.
//!
//! Every refusal is a 503 with `Cache-Control: no-store`, so no CDN keeps it after maintenance
//! ends, and `Retry-After` from the entry. Its text is the operator's message or the fixed default;
//! the crate adds no tenant id, host or database name. It is logged at debug with fixed text, once
//! per refused request.

use laravel::http::{Middleware, Next, Request, Response};

use super::TenantContext;
use super::resolution::ResolveRequestError;
use super::unavailable::refusal;
use crate::maintenance::{MaintenanceCache, MaintenanceState};
use crate::optional::optional;
use crate::tenant::TenantId;

mod front;
mod look;
mod page;

pub(crate) use front::MaintenanceFront;
pub use page::{MaintenancePage, MaintenanceVisit};

/// Status of the maintenance response.
pub(crate) const MAINTENANCE_STATUS: u16 = 503;
/// The one log line for a request refused by maintenance.
pub(crate) const MAINTENANCE_LOG: &str = "maintenance mode; answered 503";

fn logged() {
    tracing::debug!(target: "tenancy_pro::maintenance", "{MAINTENANCE_LOG}");
}

/// The 503 for a request refused by maintenance `state`, as one line of text.
pub fn maintenance_response(state: &MaintenanceState) -> Response {
    plain(state)
}

fn plain(state: &MaintenanceState) -> Response {
    logged();
    Response::new(state.body().to_owned())
        .with_status(MAINTENANCE_STATUS)
        .with_header("content-type", "text/plain; charset=utf-8")
        .with_header("x-content-type-options", "nosniff")
        .with_header("cache-control", "no-store")
        .with_header("retry-after", state.retry_after().to_string())
}

/// What a tenant request gets from `cache`: `None` to serve it, or the response that refuses it.
/// A failed read is the lookup-failure 503 (fail closed), never "not in maintenance".
pub(crate) async fn tenant_refusal(
    cache: &MaintenanceCache,
    tenant: &TenantId,
    request: &Request,
) -> Option<Response> {
    match cache.tenant(tenant).await {
        Ok(None) => None,
        Ok(Some(state)) => Some(page::direct(request, &state)),
        Err(_) => Some(refusal(ResolveRequestError::Lookup)),
    }
}

/// In a request's extensions once a tenancy step asked about maintenance.
#[derive(Clone, Copy, Debug)]
pub(super) struct Asked;

/// [`tenant_refusal`] by the cache in the container, for a step without one of its own. `None` too
/// when there is none: the application uses the middleware without the provider.
pub(super) async fn registered_refusal(tenant: &TenantId, request: &Request) -> Option<Response> {
    match optional::<MaintenanceCache>().await {
        Ok(Some(cache)) => tenant_refusal(&cache, tenant, request).await,
        Ok(None) => None,
        Err(_) => Some(refusal(ResolveRequestError::Lookup)),
    }
}

/// Behind the resolver step of `with_http`: asks about maintenance when that step did not, because
/// it is the application's own.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MaintenanceGuard;

impl Middleware for MaintenanceGuard {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let asked = request.extension::<Asked>().is_some();
        let context = request.extension::<TenantContext>();
        // A tenant that cannot be served is refused by the next step, as an unknown one.
        let tenant = context.filter(|c| !asked && c.tenant().status.is_servable());
        let refused = match tenant.map(|c| c.tenant().id.clone()) {
            Some(tenant) => registered_refusal(&tenant, &request).await,
            None => None,
        };
        match refused {
            Some(response) => Ok(response),
            None => Ok(next.run(request).await),
        }
    }
}

/// Middleware for the central (landlord) application's routes: answers the maintenance 503 while
/// central maintenance is on, and the lookup-failure 503 when the maintenance table cannot be read
/// (fail closed). Leave it off the routes that must stay up, such as a health check. It never
/// affects tenant requests, and tenant maintenance never affects it.
#[derive(Clone, Debug)]
pub struct CentralMaintenance {
    cache: MaintenanceCache,
}

impl CentralMaintenance {
    /// Reads central maintenance from `cache`. Share the cache with
    /// [`InitializeTenancy::with_maintenance`](super::InitializeTenancy::with_maintenance) so one
    /// [`MaintenanceCache::invalidate`] covers both.
    pub fn new(cache: MaintenanceCache) -> Self {
        Self { cache }
    }
}

impl Middleware for CentralMaintenance {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        match self.cache.central().await {
            Ok(None) => Ok(next.run(request).await),
            Ok(Some(state)) => Ok(maintenance_response(&state)),
            Err(_) => Ok(refusal(ResolveRequestError::Lookup)),
        }
    }
}
