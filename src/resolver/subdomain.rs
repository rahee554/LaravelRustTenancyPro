//! Resolves the tenant from the subdomain of a configured base domain: with base `example.com`,
//! `acme.example.com` is tenant `acme`.
//!
//! The host goes through [`Domain::parse`] first, the same rules as the domain strategy: ASCII
//! case is folded, a valid port and one trailing dot are removed, and IP addresses and malformed
//! names are refused.
//!
//! The host must then be exactly one label followed by a whole base domain. Comparing whole labels
//! means `evil-example.com` and `acme.example.com.evil.com` never match. The bare base domain, a
//! host outside every base and a nested name (`a.b.example.com`) are refused, as is a host that is
//! itself a configured base. With no base domain every request is refused. A reserved name (see
//! [`ReservedNames`]) is refused even when a tenant with that id exists.
//!
//! Every refusal is an error, never `Ok(None)`, so no caller can read it as a central request.

use super::reserved::ReservedNames;
use super::{RequestParts, ResolveError, TenantKey, TenantResolver};
use crate::domain::Domain;
use crate::tenant::TenantId;

/// Resolves by one label below a base domain. The label is the tenant id, so no domain row is
/// needed. A tenant id with `_` cannot be named this way: a host name cannot hold it.
#[derive(Debug, Default)]
pub struct SubdomainResolver {
    base_domains: Vec<Domain>,
    reserved: ReservedNames,
}

impl SubdomainResolver {
    /// A resolver for tenants below any of `base_domains`, never naming one of `reserved`.
    pub fn new(base_domains: &[Domain], reserved: ReservedNames) -> Self {
        Self {
            base_domains: base_domains.to_vec(),
            reserved,
        }
    }
}

impl TenantResolver for SubdomainResolver {
    fn resolve(&self, request: &RequestParts) -> Result<Option<TenantKey>, ResolveError> {
        let raw = request.host.as_deref().unwrap_or("");
        let host = raw.parse::<Domain>().map_err(ResolveError::BadHost)?;
        // A base domain names no tenant, even when it sits one label below another base.
        if self.base_domains.contains(&host) {
            return Err(ResolveError::NoSubdomain);
        }
        // The first label, and everything after it compared as a whole with each base.
        let (label, parent) = host
            .as_str()
            .split_once('.')
            .ok_or(ResolveError::NoSubdomain)?;
        if !self.base_domains.iter().any(|base| base.as_str() == parent) {
            return Err(ResolveError::NoSubdomain);
        }
        if self.reserved.contains(label) {
            return Err(ResolveError::Reserved);
        }
        let id = TenantId::new(label).map_err(|_| ResolveError::NoSubdomain)?;
        Ok(Some(TenantKey::Id(id)))
    }
}

#[cfg(test)]
#[path = "subdomain_tests.rs"]
mod tests;
