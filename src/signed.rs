// Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/signed.rs

//! Signed URLs that belong to one tenant.
//!
//! A URL signature covers the URL's scheme, host, path and query. It binds a signed URL to its
//! tenant when the tenant is in the host, path or query, but not when it comes from a header or
//! anywhere else outside the URL: a URL signed for one tenant would then open the same route for
//! another. So the signing side writes the current tenant's id into the URL as a `_tenant` query
//! parameter, and the validating side rejects any request whose `_tenant` isn't the resolved
//! tenant.
//!
//! This module is the framework-free core: [`with_tenant`] adds the parameter (failing closed
//! without a tenant), and [`check_request`] decides a request. The framework's signature check
//! (`has_valid_signature`) and its signing (`laravel::url::signed_route`) are the caller's, and
//! are passed in as facts here.
//!
//! The cryptography is the framework's (laravel-rust 0.5.0): HMAC-SHA256 keyed with `APP_KEY` over
//! the normalized origin, path and whole query, so `_tenant` and `expires` are both signed; the
//! signature is compared in constant time (`hmac` `verify_slice`); `expires` is always signed,
//! even when listed as ignored. The key stays in the framework's `App` config, whose `Debug`
//! redacts it, so this module never holds it. `framework_tests` exercises all of this end to end.

use std::fmt;

use crate::tenant::TenantId;

/// The query parameter that carries the tenant id in a tenant-signed URL.
pub const TENANT_PARAMETER: &str = "_tenant";

/// Why a signed URL was refused or could not be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SignedError {
    /// A route parameter is named `_tenant`, which the package reserves.
    Reserved,
    /// No tenant is in scope, so there is no tenant to sign for.
    NoTenant,
    /// The application lists `_tenant` in its ignored signature parameters, so a client could
    /// change it. Refused as a configuration error.
    Ignored,
    /// The signature is invalid or expired.
    InvalidSignature,
    /// `_tenant` is missing, repeated, or not the resolved tenant.
    TenantMismatch,
}

impl fmt::Display for SignedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Reserved => "`_tenant` is reserved for the tenant of a signed URL",
            Self::NoTenant => "no tenant in scope for a signed URL",
            Self::Ignored => "`_tenant` is in signed_url_ignore, so a client could change it",
            Self::InvalidSignature => "invalid or expired signature",
            Self::TenantMismatch => "signed URL is not for the resolved tenant",
        })
    }
}

impl std::error::Error for SignedError {}

/// Adds the tenant to a URL's named parameters. The tenant is required: without one this fails,
/// and a parameter named `_tenant` is refused rather than overwritten.
///
/// # Errors
///
/// [`SignedError::NoTenant`] when `tenant` is `None`; [`SignedError::Reserved`] when a parameter
/// is named `_tenant`.
pub fn with_tenant(
    parameters: Vec<(String, String)>,
    tenant: Option<&TenantId>,
) -> Result<Vec<(String, String)>, SignedError> {
    let tenant = tenant.ok_or(SignedError::NoTenant)?;
    if parameters.iter().any(|(name, _)| name == TENANT_PARAMETER) {
        return Err(SignedError::Reserved);
    }
    let mut named = parameters;
    named.push((TENANT_PARAMETER.to_owned(), tenant.as_str().to_owned()));
    Ok(named)
}

/// Every value of `_tenant` in a raw query string, in order. A pair with no `=` has an empty
/// value. Values are not percent-decoded: an encoded value fails to match, which fails closed.
#[must_use]
pub fn tenant_values(query: &str) -> Vec<&str> {
    query
        .split('&')
        .filter_map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (name == TENANT_PARAMETER).then_some(value)
        })
        .collect()
}

/// Decides a request to a tenant-signed route, in order: the application's ignored-parameter
/// configuration, the framework's signature check, then the tenant.
///
/// `ignored_by_app` is whether `_tenant` is in the application's ignored signature parameters.
/// `signature_valid` is the framework's `has_valid_signature` result for the request.
///
/// # Errors
///
/// [`SignedError::Ignored`], [`SignedError::InvalidSignature`], or
/// [`SignedError::TenantMismatch`] when `_tenant` isn't exactly one value equal to the resolved
/// tenant, or there is no resolved tenant.
pub fn check_request(
    ignored_by_app: bool,
    signature_valid: bool,
    query: &str,
    resolved: Option<&TenantId>,
) -> Result<(), SignedError> {
    if ignored_by_app {
        return Err(SignedError::Ignored);
    }
    if !signature_valid {
        return Err(SignedError::InvalidSignature);
    }
    let signed = tenant_values(query);
    match (signed.as_slice(), resolved) {
        ([value], Some(tenant)) if *value == tenant.as_str() => Ok(()),
        _ => Err(SignedError::TenantMismatch),
    }
}

#[cfg(all(test, feature = "laravel"))]
mod framework_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn acme() -> TenantId {
        TenantId::new("acme").expect("valid id")
    }

    #[test]
    fn signing_fails_closed_without_a_tenant() {
        assert_eq!(
            with_tenant(vec![("invoice".to_owned(), "42".to_owned())], None),
            Err(SignedError::NoTenant)
        );
    }

    #[test]
    fn a_reserved_parameter_is_refused_not_overwritten() {
        let params = vec![(TENANT_PARAMETER.to_owned(), "other".to_owned())];
        assert_eq!(
            with_tenant(params, Some(&acme())),
            Err(SignedError::Reserved)
        );
    }

    #[test]
    fn the_resolved_tenant_is_added_last() {
        let params = vec![("invoice".to_owned(), "42".to_owned())];
        let named = with_tenant(params, Some(&acme())).expect("tenant present");
        assert_eq!(
            named.last(),
            Some(&("_tenant".to_owned(), "acme".to_owned()))
        );
    }

    #[test]
    fn only_the_resolved_tenant_passes() {
        let acme = acme();
        assert_eq!(
            check_request(false, true, "_tenant=acme&x=1", Some(&acme)),
            Ok(())
        );
        assert_eq!(
            check_request(false, true, "_tenant=globex", Some(&acme)),
            Err(SignedError::TenantMismatch)
        );
        assert_eq!(
            check_request(false, true, "x=1", Some(&acme)),
            Err(SignedError::TenantMismatch)
        );
        assert_eq!(
            check_request(false, true, "_tenant=acme&_tenant=acme", Some(&acme)),
            Err(SignedError::TenantMismatch)
        );
        assert_eq!(
            check_request(false, true, "_tenant=acme", None),
            Err(SignedError::TenantMismatch)
        );
    }

    #[test]
    fn an_invalid_signature_or_an_ignored_tenant_is_refused_first() {
        let acme = acme();
        assert_eq!(
            check_request(false, false, "_tenant=acme", Some(&acme)),
            Err(SignedError::InvalidSignature)
        );
        assert_eq!(
            check_request(true, true, "_tenant=acme", Some(&acme)),
            Err(SignedError::Ignored)
        );
    }
}
