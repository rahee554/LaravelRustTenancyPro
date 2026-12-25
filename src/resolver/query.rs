// Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/resolvers.rs (QueryResolver).
//! Resolves the tenant from a query parameter of the request URL (`?tenant=acme`).
//!
//! The parameter is chosen by whoever sends the request, so it is trusted only when the direct
//! peer is a configured trusted proxy, the same rule as the header resolver. A value from any
//! other peer, or from a request with no peer information, is refused. An absent parameter
//! names no tenant (`Ok(None)`), and the caller refuses the request as unknown. Nothing falls
//! back to the central database.

use std::net::IpAddr;

use super::{RequestParts, ResolveError, TenantKey, TenantResolver, from_trusted_peer};
use crate::tenant::TenantId;

/// The query parameter read when none is named.
pub const DEFAULT_QUERY_PARAMETER: &str = "tenant";

/// Resolves by the `tenant` query parameter, read only from a trusted proxy.
///
/// The parameter is matched byte for byte and is not percent-decoded. An empty value names no
/// tenant. A parameter given more than once with different values is refused.
#[derive(Debug)]
pub struct QueryResolver {
    name: String,
    trusted_proxies: Vec<IpAddr>,
}

impl QueryResolver {
    /// A resolver for `tenant`, trusting only the given proxy addresses.
    pub fn new(trusted_proxies: &[IpAddr]) -> Self {
        Self {
            name: DEFAULT_QUERY_PARAMETER.to_owned(),
            trusted_proxies: trusted_proxies.iter().map(IpAddr::to_canonical).collect(),
        }
    }
}

impl TenantResolver for QueryResolver {
    fn resolve(&self, request: &RequestParts) -> Result<Option<TenantKey>, ResolveError> {
        let Some(query) = request.query.as_deref() else {
            return Ok(None);
        };
        let values: Vec<&str> = query
            .split('&')
            .filter_map(|pair| {
                let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                (name == self.name).then_some(value)
            })
            .collect();
        let Some(&value) = values.first() else {
            return Ok(None);
        };
        // Refused before anything else is read, so an untrusted caller learns nothing about the
        // parameter's contents.
        if !from_trusted_peer(request.peer, &self.trusted_proxies) {
            return Err(ResolveError::UntrustedQuery);
        }
        if values.iter().any(|other| *other != value) {
            return Err(ResolveError::AmbiguousQuery);
        }
        if value.is_empty() {
            return Ok(None);
        }
        let id = TenantId::new(value).map_err(ResolveError::BadQuery)?;
        Ok(Some(TenantKey::Id(id)))
    }

    fn address(&self, path: &str, tenant: &TenantId) -> String {
        format!("{path}?{}={tenant}", self.name)
    }
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
