//! Why a request could not be resolved (split from resolver.rs to keep files under 300 lines).

use std::fmt;

use crate::domain::DomainError;
use crate::tenant::TenantError;

/// Why a request could not be resolved. Each variant fails closed: the request is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResolveError {
    /// The host header is missing or is not a valid domain.
    BadHost(DomainError),
    /// The path does not start with a tenant segment.
    NoTenantInPath,
    /// The host is not exactly one label, usable as a tenant id, below a configured base domain.
    NoSubdomain,
    /// The path segment or subdomain label is a reserved name. It never names a tenant, even when
    /// a tenant with that id exists.
    Reserved,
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
            Self::NoSubdomain => f.write_str("cannot identify tenant from subdomain"),
            Self::Reserved => f.write_str("the name is reserved and never names a tenant"),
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
