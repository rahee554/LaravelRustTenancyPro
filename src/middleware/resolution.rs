//! The tenant resolution step. It turns a request into a [`TenantContext`] for the connection
//! middleware to use.
//!
//! Fails closed: a request that names no tenant, an unknown tenant, or a failed lookup is refused
//! with the canonical [`not_found`] response. It never falls through to the central database.
//!
//! The peer address is not supplied yet: the framework does not expose the direct connection
//! publicly. Until it does, the header strategy is refused in production, because it refuses every
//! tenant header (it cannot tell a trusted proxy from a client). Only the domain and path
//! strategies work end to end. A follow-up (RESOLVER-002-F1-F1) tracks the peer address.
//!
//! Every response this middleware returns gets the tenant `Vary` and `Cache-Control` headers (see
//! `tenant_response_headers`): a resolved tenant's response and this middleware's own refusal
//! alike, so an unknown host and a tenant refused later (suspended, no site profile) get identical
//! 404s (see `super::not_found`). The refusal already carries `Cache-Control: no-store`, which is
//! kept. Central routes do not run this middleware and are untouched.

use std::sync::Arc;

use laravel::http::{Middleware, Next, Request, Response};

use super::context::TenantContext;
use super::not_found::not_found;
use crate::backend::TenancyBackend;
use crate::queue::TenantLoader;
use crate::resolver::{RequestParts, TenantKey, TenantResolver, tenant_response_headers};
use crate::tenant::TenantId;

/// Why a request did not resolve to a tenant. Internal: the client only ever sees a 404.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveRequestError {
    /// The resolver refused the request (bad host, invalid path segment, untrusted header).
    Refused,
    /// The request named no tenant, or the named tenant does not exist.
    Unknown,
    /// The backend or loader failed. Not cached, and never treated as the central database.
    Lookup,
}

/// Resolves `parts` to a tenant. Pure apart from the backend and loader calls, so it can be tested
/// without a request.
pub async fn resolve_request(
    resolver: &dyn TenantResolver,
    backend: &dyn TenancyBackend,
    loader: &dyn TenantLoader,
    parts: &RequestParts,
) -> Result<TenantContext, ResolveRequestError> {
    let key = resolver
        .resolve(parts)
        .map_err(|_| ResolveRequestError::Refused)?
        .ok_or(ResolveRequestError::Unknown)?;
    let id = match key {
        TenantKey::Domain(domain) => {
            let owner = backend
                .tenant_for_domain(&domain)
                .await
                .map_err(|_| ResolveRequestError::Lookup)?
                .ok_or(ResolveRequestError::Unknown)?;
            TenantId::new(owner).map_err(|_| ResolveRequestError::Lookup)?
        }
        TenantKey::Id(id) => id,
    };
    let tenant = loader
        .load(&id)
        .await
        .map_err(|_| ResolveRequestError::Lookup)?
        .ok_or(ResolveRequestError::Unknown)?;
    // A loader that returns another tenant than the one asked for is refused, never served.
    if tenant.id != id {
        return Err(ResolveRequestError::Unknown);
    }
    Ok(TenantContext::new(Arc::new(tenant)))
}

/// The request as the resolver sees it. The peer is `None` until the framework exposes it.
///
/// Only values of `tenant_header` are copied (every occurrence, so the resolver can see
/// duplicates). A value that is not UTF-8 is kept in lossy form, which is never a valid tenant id,
/// so the resolver refuses it instead of the header being dropped.
pub fn request_parts(request: &Request, tenant_header: &str) -> RequestParts {
    RequestParts {
        host: Some(request.host()),
        path: request.path().to_owned(),
        headers: tenant_header_values(
            request
                .headers()
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_bytes())),
            tenant_header,
        ),
        peer: None,
    }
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
}

impl InitializeTenancy {
    /// Uses `resolver` to name the tenant, `backend` to map a domain to a tenant id, and `loader`
    /// to load the tenant record. `tenant_header` is the configured tenant header name: it is the
    /// only header the resolver sees, and tenant responses vary on it.
    pub fn new(
        resolver: Box<dyn TenantResolver>,
        backend: Arc<dyn TenancyBackend>,
        loader: Arc<dyn TenantLoader>,
        tenant_header: impl Into<String>,
    ) -> Self {
        Self {
            resolver,
            backend,
            loader,
            tenant_header: tenant_header.into(),
        }
    }
}

impl Middleware for InitializeTenancy {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let parts = request_parts(&request, &self.tenant_header);
        let response = match resolve_request(
            self.resolver.as_ref(),
            self.backend.as_ref(),
            self.loader.as_ref(),
            &parts,
        )
        .await
        {
            Ok(context) => {
                request.extensions_mut().insert(context);
                next.run(request).await
            }
            Err(_) => not_found(),
        };
        Ok(apply_tenant_headers(response, &self.tenant_header))
    }
}

#[cfg(test)]
mod tests;
