//! The tenant resolution step. It turns a request into a [`TenantContext`](super::TenantContext)
//! for the connection middleware to use.
//!
//! Fails closed: a request that names no tenant or an unknown tenant is refused with the canonical
//! [`not_found`] response; a failed lookup is refused with a 503 (see `super::unavailable`). Neither
//! falls through to the central database.
//!
//! The peer address is the direct TCP peer the server saw (`ConnectInfo<SocketAddr>`, read from
//! the request extensions), not `Request::ip()`, which reports the forwarded client behind a
//! trusted proxy. The header, query and origin strategies honour their value only when that peer is
//! a configured trusted proxy; from any other peer they refuse the request. A request with no peer
//! information (built by hand) has `peer: None`, which is never trusted, so those values are refused.
//!
//! Every response this middleware returns gets the tenant `Vary` and `Cache-Control` headers (see
//! `tenant_response_headers`): a resolved tenant's response and this middleware's own refusal
//! alike, so an unknown host and a tenant refused later (suspended, no site profile) get identical
//! 404s (see `super::not_found`). The refusal already carries `Cache-Control: no-store`, which is
//! kept. Central routes do not run this middleware and are untouched.
//!
//! **Cache (security review M5).** A domain key goes through a [`TenantRegistry`] first: a warm
//! host costs no central query, concurrent misses for one host share one lookup, and a host that
//! matched no tenant is remembered for `TENANCY_PRO_NEGATIVE_CACHE_TTL`, so repeating an unknown
//! host does not reach the central database either. A negative entry only ever answers "unknown";
//! the only way into the positive cache is a lookup that returned the tenant it was asked for.
//! Lookup failures are never cached. Id keys (path, header, query) are not cached: the registry
//! is keyed by host.
//!
//! **Invalidation.** Every hit is status-checked, but the status is the one cached. After a
//! tenant's status, domains or database settings change in this process, call
//! [`TenantRegistry::invalidate_tenant`] (or [`TenantRegistry::forget_host`] for a new host) on the
//! registry from [`InitializeTenancy::registry`] (or the one passed to
//! [`InitializeTenancy::with_registry`]). Other processes keep their entries until
//! `TENANCY_PRO_CACHE_TTL` ends, which bounds how long a suspended tenant can still be served.
//!
//! **Maintenance.** With [`InitializeTenancy::with_maintenance`], a resolved tenant that is in
//! maintenance (its own entry or the all-tenants one, see [`crate::maintenance`]) gets the
//! maintenance 503 here, before the next middleware leases its pool. Resolution runs first, so an
//! unknown or suspended tenant keeps its 404.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use laravel::axum::extract::ConnectInfo;

use laravel::http::{Middleware, Next, Request, Response};

use super::maintenance::tenant_refusal;
use super::not_found::not_found;
use super::unavailable::refusal;
use crate::backend::TenancyBackend;
use crate::config::TenancyConfig;
use crate::maintenance::MaintenanceCache;
use crate::queue::TenantLoader;
use crate::registry::TenantRegistry;
use crate::resolver::{RequestParts, TenantResolver, tenant_response_headers};

/// Why a request did not resolve to a tenant. Internal: the client sees a 404, or a 503 for
/// [`Lookup`](Self::Lookup).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveRequestError {
    /// The resolver refused the request (bad host, invalid path segment, untrusted header).
    Refused,
    /// The request named no tenant, or the named tenant does not exist.
    Unknown,
    /// The tenant exists but its status does not allow serving requests (suspended, inactive,
    /// blocked). Answered with the same 404 as [`Unknown`](Self::Unknown).
    NotServable,
    /// The backend or loader failed. Not cached, never treated as the central database. Answered
    /// with a 503 (`no-store`, `Retry-After`), not a 404, so an outage is visible and not cached.
    Lookup,
}

mod lookup;

pub use lookup::{resolve_cached, resolve_request};

/// The request as the resolver sees it. The peer is the direct connection's IP address (IPv4 stays
/// IPv4 when the server listens on `::`), or `None` when the server did not record one.
///
/// Only values of `tenant_header` and `Origin` are copied, and the raw query string (every
/// occurrence of a header, so the resolver can see duplicates). A value that is not UTF-8 is kept in lossy form, which is never a valid tenant id,
/// so the resolver refuses it instead of the header being dropped.
pub fn request_parts(request: &Request, tenant_header: &str) -> RequestParts {
    let header_pairs = || {
        request
            .headers()
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_bytes()))
    };
    // The `Origin` values are copied too, for the origin resolver. Both kinds are read only when
    // the peer is a trusted proxy, so copying them here is not a trust decision.
    let mut headers = tenant_header_values(header_pairs(), tenant_header);
    headers.extend(tenant_header_values(
        header_pairs(),
        crate::resolver::ORIGIN_HEADER,
    ));
    RequestParts {
        host: Some(request.host()),
        path: request.path().to_owned(),
        headers,
        peer: direct_peer(request),
        query: request.uri().query().map(str::to_owned),
    }
}

/// The direct peer's address in canonical form, so `::ffff:10.0.0.1` is `10.0.0.1`.
fn direct_peer(request: &Request) -> Option<IpAddr> {
    request
        .extension::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip().to_canonical())
}

/// The occurrences of `tenant_header` among `headers`, in order, with non-UTF-8 values made lossy.
pub(crate) fn tenant_header_values<'a>(
    headers: impl Iterator<Item = (&'a str, &'a [u8])>,
    tenant_header: &str,
) -> Vec<(String, String)> {
    headers
        .filter(|(name, _)| name.eq_ignore_ascii_case(tenant_header))
        .map(|(name, value)| (name.to_owned(), String::from_utf8_lossy(value).into_owned()))
        .collect()
}

/// Adds the tenant cache headers. `Vary` is merged with any the handler set; `Cache-Control` is
/// set only when the handler set none, so a stricter handler choice such as `no-store` stays.
pub(crate) fn apply_tenant_headers(response: Response, tenant_header: &str) -> Response {
    let mut response = response;
    for (name, value) in tenant_response_headers(tenant_header) {
        if name == "Vary" {
            let existing: Vec<String> = response
                .headers()
                .get_all("vary")
                .iter()
                .filter_map(|v| v.to_str().ok().map(str::to_owned))
                .collect();
            let merged = if existing.is_empty() {
                value
            } else {
                format!("{}, {value}", existing.join(", "))
            };
            response = response.with_header("vary", merged);
        } else if !response.headers().contains_key("cache-control") {
            response = response.with_header("cache-control", value);
        }
    }
    response
}

/// Middleware that attaches the request's tenant, or refuses the request with the canonical 404.
pub struct InitializeTenancy {
    resolver: Box<dyn TenantResolver>,
    backend: Arc<dyn TenancyBackend>,
    loader: Arc<dyn TenantLoader>,
    tenant_header: String,
    registry: TenantRegistry,
    /// `TENANCY_PRO_ENABLED`. When off, every request is refused before any lookup.
    enabled: bool,
    /// Maintenance entries to check after resolution; `None` checks none.
    maintenance: Option<MaintenanceCache>,
}

impl InitializeTenancy {
    /// Uses `resolver` to name the tenant, `backend` to map a domain to a tenant id, and `loader`
    /// to load the tenant record. `tenant_header` is the configured tenant header name: it is the
    /// only header the resolver sees, and tenant responses vary on it.
    ///
    /// Tenancy is on and the registry cache uses the `TENANCY_PRO_*` defaults. Use
    /// [`from_config`](Self::from_config) to apply the configured values.
    pub fn new(
        resolver: Box<dyn TenantResolver>,
        backend: Arc<dyn TenancyBackend>,
        loader: Arc<dyn TenantLoader>,
        tenant_header: impl Into<String>,
    ) -> Self {
        Self::from_config(
            resolver,
            backend,
            loader,
            tenant_header,
            &TenancyConfig::default(),
        )
    }

    /// Like [`new`](Self::new), with `TENANCY_PRO_ENABLED` and the registry cache settings
    /// (`TENANCY_PRO_CACHE_TTL`, `TENANCY_PRO_NEGATIVE_CACHE_TTL`, `TENANCY_PRO_CACHE_MAX_ENTRIES`)
    /// taken from `config`.
    pub fn from_config(
        resolver: Box<dyn TenantResolver>,
        backend: Arc<dyn TenancyBackend>,
        loader: Arc<dyn TenantLoader>,
        tenant_header: impl Into<String>,
        config: &TenancyConfig,
    ) -> Self {
        Self {
            resolver,
            backend,
            loader,
            tenant_header: tenant_header.into(),
            registry: TenantRegistry::new(config.registry_config()),
            enabled: config.enabled,
            maintenance: None,
        }
    }

    /// Answers the maintenance 503 for a resolved tenant that `cache` says is in maintenance (its
    /// own entry or the all-tenants one), before the pool is touched. A failed read of the table
    /// is the lookup-failure 503. Keep a clone of `cache` to call
    /// [`MaintenanceCache::invalidate`] after a change in this process.
    #[must_use]
    pub fn with_maintenance(mut self, cache: MaintenanceCache) -> Self {
        self.maintenance = Some(cache);
        self
    }

    /// The maintenance cache, when [`with_maintenance`](Self::with_maintenance) set one.
    pub fn maintenance(&self) -> Option<&MaintenanceCache> {
        self.maintenance.as_ref()
    }

    /// Uses `registry` (shared: it is cheap to clone) instead of the middleware's own, so the
    /// application keeps a handle to invalidate entries when a tenant changes.
    #[must_use]
    pub fn with_registry(mut self, registry: TenantRegistry) -> Self {
        self.registry = registry;
        self
    }

    /// The registry cache in front of the central lookup. Call
    /// [`TenantRegistry::invalidate_tenant`] on it after a tenant's status changes.
    pub fn registry(&self) -> &TenantRegistry {
        &self.registry
    }
}

impl Middleware for InitializeTenancy {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        if !self.enabled {
            return Ok(apply_tenant_headers(not_found(), &self.tenant_header));
        }
        let parts = request_parts(&request, &self.tenant_header);
        let response = match resolve_cached(
            &self.registry,
            self.resolver.as_ref(),
            self.backend.as_ref(),
            self.loader.as_ref(),
            &parts,
        )
        .await
        {
            Ok(context) => {
                let refused = match &self.maintenance {
                    Some(cache) => tenant_refusal(cache, &context.tenant().id).await,
                    None => None,
                };
                match refused {
                    Some(response) => response,
                    None => {
                        request.extensions_mut().insert(context);
                        next.run(request).await
                    }
                }
            }
            Err(err) => refusal(err),
        };
        Ok(apply_tenant_headers(response, &self.tenant_header))
    }
}

#[cfg(test)]
mod bypass_tests;
#[cfg(test)]
mod cache_tests;
#[cfg(test)]
mod maintenance_tests;
#[cfg(test)]
mod refusal_tests;
#[cfg(test)]
mod tests;
