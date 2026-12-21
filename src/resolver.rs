//! Pluggable tenant identification (spec section 5).
//!
//! Applications differ in how a request names its tenant: by domain, by a path prefix, by a header
//! (or query or origin) honoured only from a configured trusted peer, or by the authenticated user. The resolver is therefore a trait, and the
//! strategy is chosen at runtime from `TENANCY_PRO_RESOLVER`. Nothing here assumes one app shape.

use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

use crate::domain::{Domain, DomainError};
use crate::tenant::{TenantError, TenantId};

/// What a request gives the resolver. Built by the framework layer, never from untrusted input
/// beyond the raw values listed here.
#[derive(Debug, Clone, Default)]
pub struct RequestParts {
    /// The `Host` header, if any. It is not normalized yet.
    pub host: Option<String>,
    /// The request path, starting with `/`.
    pub path: String,
    /// Headers the caller decided to expose to the resolver (for example from a trusted proxy).
    pub headers: Vec<(String, String)>,
    /// The address the connection came from. The header, query and origin resolvers trust their
    /// value only when this address is in their trusted-proxy list.
    pub peer: Option<IpAddr>,
    /// The raw query string of the URL, without the `?`, if any. Read only by the query resolver.
    pub query: Option<String>,
}

/// Whether the direct peer is one of the trusted proxies. An absent peer is never trusted. Both
/// lists are canonical, so `::ffff:10.0.0.1` matches `10.0.0.1`.
pub(crate) fn from_trusted_peer(peer: Option<IpAddr>, trusted_proxies: &[IpAddr]) -> bool {
    peer.is_some_and(|peer| trusted_proxies.contains(&peer.to_canonical()))
}

/// The identity a resolver found. The registry turns it into a tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TenantKey {
    /// Look the tenant up by its normalized domain.
    Domain(Domain),
    /// Look the tenant up by its id.
    Id(TenantId),
}

/// Why a request could not be resolved. Each variant fails closed: the request is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// The host header is missing or is not a valid domain.
    BadHost(DomainError),
    /// The path does not start with a tenant segment.
    NoTenantInPath,
    /// The trusted header is missing or invalid.
    BadHeader(TenantError),
    /// The tenant header came from an address that is not a trusted proxy. Refused, not ignored,
    /// so a client cannot choose a tenant by sending the header directly.
    UntrustedHeader,
    /// The tenant header appears more than once with different values. Refused, because which one
    /// a proxy and this crate each pick is ambiguous, and an attacker could exploit the gap.
    AmbiguousHeader,
    /// The tenant query parameter came from an address that is not a trusted proxy. Refused.
    UntrustedQuery,
    /// The tenant query parameter has a value that is not a valid tenant id.
    BadQuery(TenantError),
    /// The tenant query parameter appears more than once with different values. Refused.
    AmbiguousQuery,
    /// The `Origin` header came from an address that is not a trusted proxy. Refused.
    UntrustedOrigin,
    /// The `Origin` header is not a serialised `http` or `https` origin with a valid host.
    BadOrigin,
    /// The `Origin` header appears more than once with different values. Refused.
    AmbiguousOrigin,
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadHost(err) => write!(f, "cannot identify tenant from host: {err}"),
            Self::NoTenantInPath => write!(f, "cannot identify tenant from path"),
            Self::BadHeader(err) => write!(f, "cannot identify tenant from header: {err}"),
            Self::UntrustedHeader => {
                f.write_str("tenant header refused: the request is not from a trusted proxy")
            }
            Self::AmbiguousHeader => f.write_str(
                "tenant header refused: it appears more than once with different values",
            ),
            Self::UntrustedQuery => f.write_str(
                "tenant query parameter refused: the request is not from a trusted proxy",
            ),
            Self::BadQuery(err) => write!(f, "cannot identify tenant from query parameter: {err}"),
            Self::AmbiguousQuery => f.write_str(
                "tenant query parameter refused: it appears more than once with different values",
            ),
            Self::UntrustedOrigin => {
                f.write_str("origin refused: the request is not from a trusted proxy")
            }
            Self::BadOrigin => f.write_str("cannot identify tenant from origin"),
            Self::AmbiguousOrigin => {
                f.write_str("origin refused: it appears more than once with different values")
            }
        }
    }
}

impl std::error::Error for ResolveError {}

/// Identifies the tenant a request is for. `Ok(None)` means the strategy does not apply to this
/// request (for example, the request is for a central route); the caller decides what that means.
pub trait TenantResolver: Send + Sync {
    /// Finds the tenant key for one request.
    fn resolve(&self, request: &RequestParts) -> Result<Option<TenantKey>, ResolveError>;
}

/// The built-in strategies, selected by `TENANCY_PRO_RESOLVER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolverKind {
    /// Tenant from the host name. The default.
    Domain,
    /// Tenant from the first path segment, such as `/acme/orders`.
    Path,
    /// Tenant from a header set by a trusted proxy.
    Header,
    /// Tenant from the `tenant` query parameter, read only from a trusted proxy.
    Query,
    /// Tenant from the host of the `Origin` header, read only from a trusted proxy.
    Origin,
}

impl FromStr for ResolverKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "domain" => Ok(Self::Domain),
            "path" => Ok(Self::Path),
            "header" => Ok(Self::Header),
            "query" => Ok(Self::Query),
            "origin" => Ok(Self::Origin),
            other => Err(format!(
                "unknown TENANCY_PRO_RESOLVER `{other}`; use domain, path, header, query or origin"
            )),
        }
    }
}

/// Builds the resolver for a runtime choice. The returned object is chosen at startup, not at
/// compile time, so one binary can serve apps that use different strategies.
///
/// The header resolver built here trusts no proxy: any request that carries the header is refused.
/// Use [`build_trusted`] to name the proxies.
pub fn build(kind: ResolverKind, header_name: &str) -> Box<dyn TenantResolver> {
    build_trusted(kind, header_name, &[])
}

/// Like [`build`], with the addresses of the proxies allowed to set the tenant header.
pub fn build_trusted(
    kind: ResolverKind,
    header_name: &str,
    trusted_proxies: &[IpAddr],
) -> Box<dyn TenantResolver> {
    match kind {
        ResolverKind::Domain => Box::new(DomainResolver),
        ResolverKind::Path => Box::new(PathResolver),
        ResolverKind::Header => Box::new(HeaderResolver {
            name: header_name.to_ascii_lowercase(),
            trusted_proxies: trusted_proxies.iter().map(IpAddr::to_canonical).collect(),
        }),
        ResolverKind::Query => Box::new(QueryResolver::new(trusted_proxies)),
        ResolverKind::Origin => Box::new(OriginResolver::new(trusted_proxies)),
    }
}

/// Resolves by the normalized `Host` header.
#[derive(Debug, Default)]
pub struct DomainResolver;

impl TenantResolver for DomainResolver {
    fn resolve(&self, request: &RequestParts) -> Result<Option<TenantKey>, ResolveError> {
        let raw = request.host.as_deref().unwrap_or("");
        let domain = raw.parse::<Domain>().map_err(ResolveError::BadHost)?;
        Ok(Some(TenantKey::Domain(domain)))
    }
}

/// Resolves by the first path segment: `/acme/orders` is tenant `acme`.
#[derive(Debug, Default)]
pub struct PathResolver;

impl TenantResolver for PathResolver {
    fn resolve(&self, request: &RequestParts) -> Result<Option<TenantKey>, ResolveError> {
        let segment = request
            .path
            .trim_start_matches('/')
            .split('/')
            .next()
            .filter(|s| !s.is_empty())
            .ok_or(ResolveError::NoTenantInPath)?;
        let id = TenantId::new(segment).map_err(|_| ResolveError::NoTenantInPath)?;
        Ok(Some(TenantKey::Id(id)))
    }
}

/// Resolves by a header. The header counts only when the connection comes from a trusted proxy:
/// a header from any other address is refused, and with no trusted proxies every such header is
/// refused.
#[derive(Debug)]
pub struct HeaderResolver {
    name: String,
    trusted_proxies: Vec<IpAddr>,
}

impl TenantResolver for HeaderResolver {
    fn resolve(&self, request: &RequestParts) -> Result<Option<TenantKey>, ResolveError> {
        let mut values = request
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(&self.name))
            .map(|(_, v)| v);
        let Some(value) = values.next() else {
            return Ok(None);
        };
        // Both sides are canonical, so an IPv4-mapped IPv6 address (`::ffff:10.0.0.1`) is the same
        // peer as `10.0.0.1`. Any other mismatch is refused (fail closed).
        let trusted = request
            .peer
            .is_some_and(|peer| self.trusted_proxies.contains(&peer.to_canonical()));
        if !trusted {
            return Err(ResolveError::UntrustedHeader);
        }
        if values.any(|other| other != value) {
            return Err(ResolveError::AmbiguousHeader);
        }
        let id = TenantId::new(value.as_str()).map_err(ResolveError::BadHeader)?;
        Ok(Some(TenantKey::Id(id)))
    }
}

/// Response headers for a tenant's pages. `Vary` (on `Host` and on `header_name`, the configured
/// tenant header) stops a shared cache from serving one tenant's page to another, and `private`
/// keeps it out of shared caches altogether. A header never makes the tenant lookup faster: the
/// registry cache does that. `InitializeTenancy` applies these to every tenant response.
pub fn tenant_response_headers(header_name: &str) -> [(&'static str, String); 2] {
    [
        ("Vary", format!("Host, {header_name}")),
        ("Cache-Control", "private, no-cache".to_owned()),
    ]
}

mod origin;
mod query;

pub use origin::{ORIGIN_HEADER, OriginResolver};
pub use query::{DEFAULT_QUERY_PARAMETER, QueryResolver};

#[cfg(test)]
mod tests;
