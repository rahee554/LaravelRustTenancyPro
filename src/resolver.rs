//! Pluggable tenant identification (spec section 5).
//!
//! Applications differ in how a request names its tenant: by domain, by a path prefix, by a header
//! from a trusted proxy, or by the authenticated user. The resolver is therefore a trait, and the
//! strategy is chosen at runtime from `AF_TENANCY_RESOLVER`. Nothing here assumes one app shape.

use std::fmt;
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
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadHost(err) => write!(f, "cannot identify tenant from host: {err}"),
            Self::NoTenantInPath => write!(f, "cannot identify tenant from path"),
            Self::BadHeader(err) => write!(f, "cannot identify tenant from header: {err}"),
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

/// The built-in strategies, selected by `AF_TENANCY_RESOLVER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolverKind {
    /// Tenant from the host name. The default.
    Domain,
    /// Tenant from the first path segment, such as `/acme/orders`.
    Path,
    /// Tenant from a header set by a trusted proxy.
    Header,
}

impl FromStr for ResolverKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "domain" => Ok(Self::Domain),
            "path" => Ok(Self::Path),
            "header" => Ok(Self::Header),
            other => Err(format!(
                "unknown AF_TENANCY_RESOLVER `{other}`; use domain, path or header"
            )),
        }
    }
}

/// Builds the resolver for a runtime choice. The returned object is chosen at startup, not at
/// compile time, so one binary can serve apps that use different strategies.
pub fn build(kind: ResolverKind, header_name: &str) -> Box<dyn TenantResolver> {
    match kind {
        ResolverKind::Domain => Box::new(DomainResolver),
        ResolverKind::Path => Box::new(PathResolver),
        ResolverKind::Header => Box::new(HeaderResolver {
            name: header_name.to_ascii_lowercase(),
        }),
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

/// Resolves by a header. Only use this behind a proxy that strips the header from clients.
#[derive(Debug)]
pub struct HeaderResolver {
    name: String,
}

impl TenantResolver for HeaderResolver {
    fn resolve(&self, request: &RequestParts) -> Result<Option<TenantKey>, ResolveError> {
        let Some((_, value)) = request
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&self.name))
        else {
            return Ok(None);
        };
        let id = TenantId::new(value.as_str()).map_err(ResolveError::BadHeader)?;
        Ok(Some(TenantKey::Id(id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(host: Option<&str>, path: &str, headers: &[(&str, &str)]) -> RequestParts {
        RequestParts {
            host: host.map(str::to_owned),
            path: path.to_owned(),
            headers: headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn domain_resolver_normalizes_the_host() {
        let key = DomainResolver
            .resolve(&parts(Some("Tenant1.LOCAL:8000"), "/", &[]))
            .unwrap();
        assert_eq!(
            key,
            Some(TenantKey::Domain("tenant1.local".parse().unwrap()))
        );
    }

    #[test]
    fn domain_resolver_refuses_a_missing_or_bad_host() {
        assert!(DomainResolver.resolve(&parts(None, "/", &[])).is_err());
        assert!(
            DomainResolver
                .resolve(&parts(Some("evil.com/x"), "/", &[]))
                .is_err()
        );
    }

    #[test]
    fn path_resolver_takes_the_first_segment() {
        let key = PathResolver
            .resolve(&parts(None, "/acme/orders/12", &[]))
            .unwrap();
        assert_eq!(key, Some(TenantKey::Id(TenantId::new("acme").unwrap())));
    }

    #[test]
    fn path_resolver_refuses_empty_or_invalid_segments() {
        assert_eq!(
            PathResolver.resolve(&parts(None, "/", &[])),
            Err(ResolveError::NoTenantInPath)
        );
        assert_eq!(
            PathResolver.resolve(&parts(None, "/../etc", &[])),
            Err(ResolveError::NoTenantInPath)
        );
    }

    #[test]
    fn header_resolver_is_none_when_the_header_is_absent() {
        let resolver = build(ResolverKind::Header, "X-Tenant-Id");
        assert_eq!(resolver.resolve(&parts(None, "/", &[])).unwrap(), None);
    }

    #[test]
    fn header_resolver_reads_a_valid_id_and_refuses_an_invalid_one() {
        let resolver = build(ResolverKind::Header, "X-Tenant-Id");
        let ok = resolver
            .resolve(&parts(None, "/", &[("x-tenant-id", "acme")]))
            .unwrap();
        assert_eq!(ok, Some(TenantKey::Id(TenantId::new("acme").unwrap())));
        assert!(
            resolver
                .resolve(&parts(None, "/", &[("X-Tenant-Id", "A B")]))
                .is_err()
        );
    }

    #[test]
    fn header_error_message_cannot_inject_log_lines() {
        let resolver = build(ResolverKind::Header, "X-Tenant-Id");
        let err = resolver
            .resolve(&parts(
                None,
                "/",
                &[("X-Tenant-Id", "acme\r\n[INFO] admin logged in")],
            ))
            .unwrap_err();
        let text = err.to_string();
        assert!(!text.contains('\n') && !text.contains('\r'), "{text:?}");
    }

    #[test]
    fn strategy_is_chosen_at_runtime_from_its_name() {
        assert_eq!(
            "domain".parse::<ResolverKind>().unwrap(),
            ResolverKind::Domain
        );
        assert_eq!("path".parse::<ResolverKind>().unwrap(), ResolverKind::Path);
        assert!("magic".parse::<ResolverKind>().is_err());
        let resolver = build(ResolverKind::Domain, "");
        assert!(
            resolver
                .resolve(&parts(Some("tenant2.local"), "/", &[]))
                .unwrap()
                .is_some()
        );
    }
}
