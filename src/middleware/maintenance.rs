//! The maintenance 503 (see [`crate::maintenance`]), and [`CentralMaintenance`], the middleware the
//! central application puts on its own routes.
//!
//! The answer is a 503 with `Cache-Control: no-store`, so no CDN keeps it after maintenance ends,
//! and `Retry-After` from the entry. The body is the operator's message or the fixed default; the
//! crate adds no tenant id, host or database name. It is logged at debug with fixed text, once per
//! refused request.

use laravel::http::{Middleware, Next, Request, Response};

use super::resolution::ResolveRequestError;
use super::unavailable::refusal;
use crate::maintenance::{MaintenanceCache, MaintenanceState};

/// Status of the maintenance response.
pub(crate) const MAINTENANCE_STATUS: u16 = 503;
/// The one log line for a request refused by maintenance.
pub(crate) const MAINTENANCE_LOG: &str = "maintenance mode; answered 503";

/// The 503 for a request refused by maintenance `state`.
pub fn maintenance_response(state: &MaintenanceState) -> Response {
    tracing::debug!(target: "tenancy_pro::maintenance", "{MAINTENANCE_LOG}");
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
    tenant: &crate::tenant::TenantId,
) -> Option<Response> {
    match cache.tenant(tenant).await {
        Ok(None) => None,
        Ok(Some(state)) => Some(maintenance_response(&state)),
        Err(_) => Some(refusal(ResolveRequestError::Lookup)),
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
