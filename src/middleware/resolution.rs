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
//! Lookup failures are never cached. Id keys (subdomain, path, header, query) are not cached: the registry
//! is keyed by host.
//!
//! **Invalidation.** Every hit is status-checked, but the status is the one cached. After a
//! tenant's status, domains or database settings change in this process, call
//! [`TenantRegistry::invalidate_tenant`] (or [`TenantRegistry::forget_host`] for a new host) on the
//! registry from [`InitializeTenancy::registry`] (or the one passed to
//! [`InitializeTenancy::with_registry`]). With `TenancyServiceProvider` a change of status made in
//! another process is seen within about 30 seconds (`status_watch`); everything else, and a status
//! without the provider, when `TENANCY_PRO_CACHE_TTL` ends. A record that the
//! pool budget refuses because the tenant has moved since is dropped by itself.
//!
//! **Maintenance.** A resolved tenant that is in maintenance (its own entry or the all-tenants one,
//! see [`crate::maintenance`]) gets the maintenance 503 here, before the next middleware leases its
//! pool. The entries come from the cache of [`InitializeTenancy::with_maintenance`], or without one
//! from the cache `TenancyServiceProvider` keeps in the container, so nothing has to be wired.
//! Resolution runs first, so an unknown or suspended tenant keeps its 404.
//!
//! That cache also names the tenants that moved to another database (`crate::moves`): a record read
//! before the move is dropped, in every process.

use std::sync::Arc;

use laravel::http::{Middleware, Next, Request, Response};

use super::maintenance::{Asked, registered_refusal, tenant_refusal};
use super::not_found::not_found;
use super::outdated::CachedIn;
use super::suspension::refused;
use super::unavailable::refusal;
use crate::backend::TenancyBackend;
use crate::config::TenancyConfig;
use crate::maintenance::MaintenanceCache;
use crate::queue::TenantLoader;
use crate::registry::TenantRegistry;
use crate::resolver::TenantResolver;

/// Why a request did not resolve to a tenant. Internal: the client sees a 404, or a 503 for
/// [`Lookup`](Self::Lookup).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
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

mod host;
mod lookup;
mod moved;
mod parts;
mod shared;
mod status_watch;

pub(crate) use host::request_host;
pub use lookup::{resolve_cached, resolve_request};
pub(crate) use parts::apply_tenant_headers;
pub use parts::request_parts;
#[cfg(test)]
pub(crate) use parts::tenant_header_values;
pub(crate) use shared::ResolverParts;
use status_watch::StatusWatch;

/// Middleware that attaches the request's tenant, or refuses the request with the canonical 404.
pub struct InitializeTenancy {
    resolver: Arc<dyn TenantResolver>,
    backend: Arc<dyn TenancyBackend>,
    loader: Arc<dyn TenantLoader>,
    tenant_header: String,
    /// The request headers besides `Host` that tenant responses vary on.
    vary_on: String,
    registry: TenantRegistry,
    /// Follows a status changed in another process.
    watch: Arc<StatusWatch>,
    /// `TENANCY_PRO_ENABLED`. When off, every request is refused before any lookup.
    enabled: bool,
    /// Maintenance entries to check after resolution; `None` asks the cache in the container.
    maintenance: Option<MaintenanceCache>,
    moved: moved::Moved,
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
        let tenant_header = tenant_header.into();
        let vary_on = match resolver.vary_header() {
            Some(name) if !name.eq_ignore_ascii_case(&tenant_header) => {
                format!("{tenant_header}, {name}")
            }
            _ => tenant_header.clone(),
        };
        Self {
            resolver: Arc::from(resolver),
            backend,
            loader,
            tenant_header,
            vary_on,
            registry: TenantRegistry::new(config.registry_config()),
            watch: Arc::default(),
            enabled: config.enabled,
            maintenance: None,
            moved: moved::Moved::default(),
        }
    }

    /// Asks `cache` whether a resolved tenant is in maintenance, instead of the cache that
    /// `TenancyServiceProvider` keeps for the central table: for entries kept elsewhere, or for
    /// another time to live. A failed read is the lookup-failure 503. The provider registers
    /// `cache` in the container, for [`MaintenanceCache::invalidate`] after a change in this
    /// process.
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
            return Ok(apply_tenant_headers(not_found(), &self.vary_on));
        }
        let parts = request_parts(&request, &self.tenant_header);
        self.watch.follow(&self.registry).await;
        let resolve = || {
            resolve_cached(
                &self.registry,
                self.resolver.as_ref(),
                self.backend.as_ref(),
                self.loader.as_ref(),
                &parts,
            )
        };
        let mut resolved = resolve().await;
        // The tenant moved to another database since its record was read (`crate::moves`).
        if let Ok(context) = &resolved
            && self
                .moved
                .outdated(self.maintenance.as_ref(), &self.registry, context)
                .await
        {
            resolved = resolve().await;
        }
        let response = match resolved {
            Ok(context) => {
                let id = &context.tenant().id;
                let refused = match &self.maintenance {
                    Some(cache) => tenant_refusal(cache, id, &request).await,
                    None => registered_refusal(id, &request).await,
                };
                match refused {
                    Some(response) => response,
                    None => {
                        let cached_in = CachedIn(self.registry.clone());
                        request.extensions_mut().insert(cached_in);
                        request.extensions_mut().insert(context);
                        request.extensions_mut().insert(Asked);
                        next.run(request).await
                    }
                }
            }
            Err(ResolveRequestError::NotServable) => refused(self.resolver.as_ref(), &parts).await,
            Err(err) => refusal(err),
        };
        Ok(apply_tenant_headers(response, &self.vary_on))
    }
}

#[cfg(test)]
use crate::resolver::RequestParts;

#[cfg(test)]
mod bypass_tests;
#[cfg(test)]
mod cache_tests;
#[cfg(test)]
mod exhaustive_tests;
#[cfg(test)]
mod host_tests;
#[cfg(test)]
mod maintenance_tests;
#[cfg(test)]
mod moved_notice_tests;
#[cfg(all(test, feature = "sqlite"))]
mod moved_tests;
#[cfg(test)]
mod old_login_tests;
#[cfg(test)]
mod refusal_tests;
#[cfg(test)]
mod reserved_tests;
#[cfg(all(test, feature = "sqlite"))]
mod status_watch_tests;
#[cfg(test)]
mod tests;
