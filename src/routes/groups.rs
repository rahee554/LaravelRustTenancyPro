//! Router helpers that declare the three route scopes (feature `laravel`).
//!
//! Framework facts (laravel-rust-http 0.5.0, verified in the registry source):
//! - `Router::domain` / `RouteGroup::domain` / `RouteGroup::group` (`src/routing/router.rs:340`,
//!   `:452`, `:543`). A domain pattern of literal labels matches one host exactly
//!   (`src/routing/domain.rs:46-58`), and a route with a domain wins over one without
//!   (`router.rs:328-329`).
//! - `Router::middleware` (`router.rs:345`) takes any `Middleware` (`IntoMiddleware` blanket impl,
//!   `src/http/middleware/pipeline.rs:828`), so `TenantConnection` can be attached to a group.
//! - `Routing::routes` registers without a middleware group (`src/routing/files.rs:39-42`).
//! - A route's own middleware runs inside its group's (`src/routing/table.rs:839-840`). The
//!   provider puts `TenantConnection` in the `web` and `api` groups (`provider.rs`), so a
//!   tenant-only group registered there already runs on the tenant connection; `TenantScope`
//!   then passes through instead of leasing a second time.

use std::fmt;

use laravel::db;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::routing::Router;

use super::guards::{CentralScopeGuard, TenantHostGuard};
use super::{UniversalMarker, UniversalRule};
use crate::domain::CentralDomains;
use crate::middleware::{TenantConnection, TenantContext};
use crate::pool::connection_name_of;

/// Route-level tenancy for tenant-only groups. When the request already runs on its tenant's
/// connection (the provider's `TenantConnection` in the `web` or `api` group holds the lease), it
/// passes through. Otherwise, for a group outside both (`Routing::routes`), it runs
/// `TenantConnection` itself, which refuses a request without a servable tenant.
#[derive(Clone, Debug)]
struct TenantScope(TenantConnection);

impl Middleware for TenantScope {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let entered = request.extension::<TenantContext>().is_some_and(|context| {
            // `default_connection_name` reads the `using_connection` override first
            // (`laravel-rust-database-0.5.0/src/db.rs:321-323`).
            db::manager().default_connection_name() == connection_name_of(&context.tenant().id)
        });
        if entered {
            Ok(next.run(request).await)
        } else {
            self.0.handle(request, next).await
        }
    }
}

/// Why a route group could not be declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RouteGroupError {
    /// No central domain is configured, so a central-only group would match nothing (or, if it
    /// were registered without a domain, every host). Refused instead.
    NoCentralDomains,
    /// The universal marker states a different rule than the helper declares.
    MarkerMismatch,
}

fn require_rule(marker: &UniversalMarker, rule: UniversalRule) -> Result<(), RouteGroupError> {
    if marker.rule() == rule {
        Ok(())
    } else {
        Err(RouteGroupError::MarkerMismatch)
    }
}

impl fmt::Display for RouteGroupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCentralDomains => {
                f.write_str("a central-only route group needs at least one central domain")
            }
            Self::MarkerMismatch => {
                f.write_str("the universal marker states a different rule than this group")
            }
        }
    }
}

impl std::error::Error for RouteGroupError {}

/// Declares a central-only group: `routes` is registered once inside `domain(<host>)` for every
/// central domain, so no route of the group matches a tenant host (404). Register it through
/// `Routing::routes`, which adds no tenancy middleware.
pub fn central_only(
    router: &mut Router,
    central: &CentralDomains,
    routes: impl Fn(&mut Router),
) -> Result<(), RouteGroupError> {
    if central.is_empty() {
        return Err(RouteGroupError::NoCentralDomains);
    }
    for domain in central.iter() {
        router.domain(domain.as_str()).group(|r| {
            r.middleware(CentralScopeGuard).group(&routes);
        });
    }
    Ok(())
}

/// Declares a tenant-only group: `routes` runs behind a guard that answers 404 on a central host,
/// then on the tenant's connection, and answers 404 when the request has no servable tenant.
/// Register it through `Routing::web` or `Routing::api`, where the provider's `TenantConnection`
/// already runs (`tenancy` is then not leased again); never opt it out of the tenancy middleware.
/// Registered elsewhere, `tenancy` runs here.
pub fn tenant_only(
    router: &mut Router,
    central: &CentralDomains,
    tenancy: &TenantConnection,
    routes: impl FnOnce(&mut Router),
) {
    router.middleware(TenantHostGuard::new(central)).group(|r| {
        r.middleware(TenantScope(tenancy.clone())).group(routes);
    });
}

/// Declares a universal group with rule [`UniversalRule::NoData`]: one handler on every host,
/// without the tenancy middleware. The handlers must touch no tenant data and no central data.
/// Under the `path` resolver no tenant id may equal the group's first path segment.
/// The `marker` must state `NoData`; any other rule is refused and nothing is registered.
pub fn universal_no_data(
    router: &mut Router,
    marker: &UniversalMarker,
    routes: impl FnOnce(&mut Router),
) -> Result<(), RouteGroupError> {
    require_rule(marker, UniversalRule::NoData)?;
    router.group(routes);
    Ok(())
}

/// Declares a universal group with rule [`UniversalRule::HostSplit`]: the same paths with
/// `central_routes` on the central domains and `tenant_routes` behind `tenancy` elsewhere.
/// The `marker` must state `HostSplit`; any other rule is refused and nothing is registered.
pub fn universal_split(
    router: &mut Router,
    marker: &UniversalMarker,
    central: &CentralDomains,
    tenancy: &TenantConnection,
    central_routes: impl Fn(&mut Router),
    tenant_routes: impl FnOnce(&mut Router),
) -> Result<(), RouteGroupError> {
    require_rule(marker, UniversalRule::HostSplit)?;
    central_only(router, central, central_routes)?;
    tenant_only(router, central, tenancy, tenant_routes);
    Ok(())
}
