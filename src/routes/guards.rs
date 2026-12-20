//! Route-scope guards (feature `laravel`).
//!
//! Framework facts (laravel-rust-http 0.3.0): `Request::host()` is the request host without its
//! port (`src/http/request.rs:487`); `Request::extension` reads request extensions (`:735`).
//! Middleware listed first on a group runs first.
//!
//! The two guards answer 404 differently on purpose. `TenantHostGuard` refuses a tenant route, so
//! it sends the canonical not-found response (`crate::middleware::not_found`), the same bytes as an
//! unknown host or a suspended tenant. `CentralScopeGuard` refuses a central route, which a tenant
//! host never matches (the router answers its own 404 there), so it uses the framework's 404 to
//! look like that route miss.

use laravel::http::{Middleware, Next, Request, Response};

use super::HostKind;
use crate::domain::CentralDomains;
use crate::middleware::{TenantContext, not_found};

/// Middleware for central-only groups: answers 404 when the request carries a tenant context.
/// The domain match already keeps tenant hosts out; this stops a request that was resolved to a
/// tenant (and so may sit on a tenant connection) from reaching central routes.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CentralScopeGuard;

impl Middleware for CentralScopeGuard {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        if request.extension::<TenantContext>().is_some() {
            return Err(laravel::abort(404));
        }
        Ok(next.run(request).await)
    }
}

/// Middleware for tenant-only groups: answers 404 on a central host, whatever the request carries.
#[derive(Clone, Debug)]
pub(super) struct TenantHostGuard {
    central: CentralDomains,
}

impl TenantHostGuard {
    pub(super) fn new(central: &CentralDomains) -> Self {
        Self {
            central: central.clone(),
        }
    }
}

impl Middleware for TenantHostGuard {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        if HostKind::of(&self.central, &request.host()) == HostKind::Central {
            return Ok(not_found());
        }
        Ok(next.run(request).await)
    }
}
