//! Pluggable tenant identification (spec section 5).
//!
//! Applications differ in how a request names its tenant: by domain, by a path prefix, by a header
//! (or query or origin) honoured only from a configured trusted peer, or by the authenticated user. The resolver is therefore a trait, and the
//! strategy is chosen at runtime from `TENANCY_PRO_RESOLVER`. Nothing here assumes one app shape.

use std::net::IpAddr;
use std::str::FromStr;

use crate::domain::Domain;
use crate::tenant::TenantId;

/// What a request gives the resolver. Built by the framework layer, never from untrusted input
/// beyond the raw values listed here.
#[derive(Debug, Clone, Default)]
pub struct RequestParts {
    /// The host the request names, if any. It is not normalized yet.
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

/// Identifies the tenant a request is for. `Ok(None)` means the strategy does not apply to this
/// request (for example, the request is for a central route); the caller decides what that means.
pub trait TenantResolver: Send + Sync {
    /// Finds the tenant key for one request.
    fn resolve(&self, request: &RequestParts) -> Result<Option<TenantKey>, ResolveError>;

    /// The request header this strategy reads, when it is neither `Host` nor the configured tenant
    /// header. `InitializeTenancy` adds it to `Vary`, so a shared cache cannot answer one tenant's
    /// request with another tenant's page when a handler makes its response cacheable.
    fn vary_header(&self) -> Option<&'static str> {
        None
    }

    /// The address of `path` (which starts with `/`) among the pages of `tenant`, on the host the
    /// request named. A strategy that finds the tenant in the path or the query adds it here, so
    /// a redirect made by the package stays with the tenant.
    fn address(&self, path: &str, tenant: &TenantId) -> String {
        let _ = tenant;
        path.to_owned()
    }
}

/// The built-in strategies, selected by `TENANCY_PRO_RESOLVER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResolverKind {
    /// Tenant from the host name. The default.
    Domain,
    /// Tenant from the first path segment, such as `/acme/orders`.
    Path,
    /// Tenant from one label below a configured base domain, such as `acme.example.com`.
    Subdomain,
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
            "subdomain" => Ok(Self::Subdomain),
            "header" => Ok(Self::Header),
            "query" => Ok(Self::Query),
            "origin" => Ok(Self::Origin),
            other => Err(format!(
                "unknown TENANCY_PRO_RESOLVER `{other}`; use domain, subdomain, path, header, query or origin"
            )),
        }
    }
}

/// Builds the resolver for a runtime choice. The returned object is chosen at startup, not at
/// compile time, so one binary can serve apps that use different strategies.
///
/// The header resolver built here trusts no proxy: any request that carries the header is refused.
/// Use [`build_trusted`] to name the proxies, and [`build_with`] for the subdomain strategy,
/// which refuses every request without a base domain.
pub fn build(kind: ResolverKind, header_name: &str) -> Box<dyn TenantResolver> {
    build_trusted(kind, header_name, &[])
}

/// Like [`build`], with the addresses of the proxies allowed to set the tenant header.
pub fn build_trusted(
    kind: ResolverKind,
    header_name: &str,
    trusted_proxies: &[IpAddr],
) -> Box<dyn TenantResolver> {
    build_with(
        kind,
        header_name,
        trusted_proxies,
        &ResolverOptions::default(),
    )
}

/// Like [`build_trusted`], with the base domains of the subdomain strategy and the reserved names
/// of the path and subdomain strategies. Take `options` from
/// `TenancyConfig::resolver_options` (feature `laravel`) to apply the settings.
pub fn build_with(
    kind: ResolverKind,
    header_name: &str,
    trusted_proxies: &[IpAddr],
    options: &ResolverOptions,
) -> Box<dyn TenantResolver> {
    match kind {
        ResolverKind::Domain => Box::new(DomainResolver),
        ResolverKind::Path => Box::new(ReservedPathResolver::new(options.reserved_names.clone())),
        ResolverKind::Subdomain => Box::new(SubdomainResolver::new(
            &options.base_domains,
            options.subdomain_reserved_names(),
        )),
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

/// Response headers for a tenant's pages. `Vary` (on `Host`, on `X-Forwarded-Host`, which names the
/// host behind a trusted proxy, and on `header_name`, the configured tenant header) stops a shared cache from serving one tenant's page to another, and `private`
/// keeps it out of shared caches altogether. A header never makes the tenant lookup faster: the
/// registry cache does that. `InitializeTenancy` applies these to every tenant response.
pub fn tenant_response_headers(header_name: &str) -> [(&'static str, String); 2] {
    [
        ("Vary", format!("Host, X-Forwarded-Host, {header_name}")),
        ("Cache-Control", "private, no-cache".to_owned()),
    ]
}

mod error;
mod options;
mod origin;
mod path;
mod query;
mod reserved;
mod subdomain;

pub use error::ResolveError;
pub use options::ResolverOptions;
pub use origin::{ORIGIN_HEADER, OriginResolver};
pub use path::{PathResolver, ReservedPathResolver};
pub use query::{DEFAULT_QUERY_PARAMETER, QueryResolver};
pub use reserved::{DEFAULT_RESERVED_NAMES, ReservedNames};
pub use subdomain::SubdomainResolver;

#[cfg(test)]
mod tests;
