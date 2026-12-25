//! Resolves the tenant from the first path segment: `/acme/orders` is tenant `acme`.
//!
//! The path is read as the request sent it (`Request::path`), with no decoding and no
//! normalising:
//!
//! - only the one leading slash is skipped. `//acme/orders` has an empty first segment and is
//!   refused, as the router does not read `acme` as its first segment either;
//! - percent-encoding is not decoded. `%` is never part of a tenant id, so `/%61cme` is refused;
//! - dot segments are not resolved. `/./acme` and `/../acme` are refused, and `/acme/../globex` is
//!   tenant `acme`. A proxy that rewrites paths must do so before the request reaches the
//!   application.
//!
//! A reserved name (see [`ReservedNames`]) is refused in any ASCII case, before the segment is
//! read as a tenant id.

use super::reserved::{CONSOLE, ReservedNames, is_default_reserved};
use super::{RequestParts, ResolveError, TenantKey, TenantResolver};
use crate::tenant::TenantId;

/// Resolves by the first path segment, refusing the
/// [default reserved names](super::DEFAULT_RESERVED_NAMES). Use [`ReservedPathResolver`] for
/// another list.
#[derive(Debug, Default)]
pub struct PathResolver;

impl TenantResolver for PathResolver {
    fn resolve(&self, request: &RequestParts) -> Result<Option<TenantKey>, ResolveError> {
        first_segment(&request.path, is_default_reserved)
    }

    fn address(&self, path: &str, tenant: &TenantId) -> String {
        format!("/{tenant}{}", path.trim_end_matches('/'))
    }
}

/// Like [`PathResolver`], with the application's own reserved names. `tenancy-pro`, the Admin
/// Console's, is refused whatever the list says.
#[derive(Debug, Default)]
pub struct ReservedPathResolver {
    reserved: ReservedNames,
}

impl ReservedPathResolver {
    /// A path resolver that never names one of `reserved` as a tenant.
    pub fn new(reserved: ReservedNames) -> Self {
        Self { reserved }
    }
}

impl TenantResolver for ReservedPathResolver {
    fn resolve(&self, request: &RequestParts) -> Result<Option<TenantKey>, ResolveError> {
        first_segment(&request.path, |name| {
            name.eq_ignore_ascii_case(CONSOLE) || self.reserved.contains(name)
        })
    }

    fn address(&self, path: &str, tenant: &TenantId) -> String {
        format!("/{tenant}{}", path.trim_end_matches('/'))
    }
}

fn first_segment(
    path: &str,
    is_reserved: impl Fn(&str) -> bool,
) -> Result<Option<TenantKey>, ResolveError> {
    let segment = path
        .strip_prefix('/')
        .unwrap_or(path)
        .split('/')
        .next()
        .filter(|s| !s.is_empty())
        .ok_or(ResolveError::NoTenantInPath)?;
    if is_reserved(segment) {
        return Err(ResolveError::Reserved);
    }
    let id = TenantId::new(segment).map_err(|_| ResolveError::NoTenantInPath)?;
    Ok(Some(TenantKey::Id(id)))
}

#[cfg(test)]
#[path = "path_tests.rs"]
mod tests;
