// Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/resolvers.rs (origin_host, parse_origin).
//! Resolves the tenant from the `Origin` header of a browser request.
//!
//! Any client can send any `Origin`, so the header is trusted only when the direct peer is a
//! configured trusted proxy, the same rule as the header resolver. The origin's host is looked up
//! as a domain, like the domain strategy. An absent header names no tenant (`Ok(None)`). A
//! malformed or repeated origin is refused. Nothing falls back to the central database.

use std::net::IpAddr;

use super::{RequestParts, ResolveError, TenantKey, TenantResolver, from_trusted_peer};
use crate::domain::Domain;

/// The header this resolver reads. `request_parts` copies it into `RequestParts::headers`.
pub const ORIGIN_HEADER: &str = "origin";

/// Resolves by the host of the `Origin` header, read only from a trusted proxy.
#[derive(Debug)]
pub struct OriginResolver {
    trusted_proxies: Vec<IpAddr>,
}

impl OriginResolver {
    /// A resolver that trusts only the given proxy addresses to supply `Origin`.
    pub fn new(trusted_proxies: &[IpAddr]) -> Self {
        Self {
            trusted_proxies: trusted_proxies.iter().map(IpAddr::to_canonical).collect(),
        }
    }
}

impl TenantResolver for OriginResolver {
    fn resolve(&self, request: &RequestParts) -> Result<Option<TenantKey>, ResolveError> {
        let mut values = request
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(ORIGIN_HEADER))
            .map(|(_, v)| v);
        let Some(value) = values.next() else {
            return Ok(None);
        };
        if !from_trusted_peer(request.peer, &self.trusted_proxies) {
            return Err(ResolveError::UntrustedOrigin);
        }
        if values.any(|other| other != value) {
            return Err(ResolveError::AmbiguousOrigin);
        }
        let domain = parse_origin(value).ok_or(ResolveError::BadOrigin)?;
        Ok(Some(TenantKey::Domain(domain)))
    }

    fn vary_header(&self) -> Option<&'static str> {
        Some("Origin")
    }
}

/// The domain of a serialised origin such as `https://acme.example.com:8443`, or `None`.
///
/// Accepted: `http` or `https` (any case), `://`, a host name that the domain rules accept, and
/// an optional numeric port. A path, user info, query, fragment, IPv6 literal or `null` is not
/// accepted.
pub fn parse_origin(origin: &str) -> Option<Domain> {
    let (scheme, authority) = origin.split_once("://")?;
    let web = scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http");
    if !web || authority.is_empty() || authority.contains(['@', '/', '?', '#', '[', ']']) {
        return None;
    }
    // `Domain::parse` strips and validates the port (1 to 65535, at most 5 digits, one `:` only).
    Domain::parse(authority).ok()
}
