//! The tenant header is trusted only from a trusted proxy, and tenant responses carry
//! headers that keep shared caches from mixing tenants.

use laravel_rust_tenancy_pro::TenantResolver;
use laravel_rust_tenancy_pro::{
    RequestParts, ResolveError, ResolverKind, TenantKey, build_trusted, tenant_response_headers,
};

const PROXY: &str = "10.0.0.1";

fn proxy_resolver() -> Box<dyn TenantResolver> {
    build_trusted(
        ResolverKind::Header,
        "X-Tenant-Id",
        &[PROXY.parse().expect("valid address")],
    )
}

fn request(peer: Option<&str>, header: Option<&str>) -> RequestParts {
    let headers: Vec<(&str, &str)> = header.map(|v| ("X-Tenant-Id", v)).into_iter().collect();
    request_with(peer, &headers)
}

fn request_with(peer: Option<&str>, headers: &[(&str, &str)]) -> RequestParts {
    RequestParts {
        host: Some("app.example.test".to_owned()),
        path: "/".to_owned(),
        headers: headers
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        peer: peer.map(|p| p.parse().expect("valid address")),
        query: None,
    }
}

#[test]
fn a_header_from_the_trusted_proxy_names_the_tenant() {
    let key = proxy_resolver()
        .resolve(&request(Some(PROXY), Some("acme")))
        .unwrap();
    assert_eq!(
        key,
        Some(TenantKey::Id(
            laravel_rust_tenancy_pro::TenantId::new("acme").unwrap()
        ))
    );
}

#[test]
fn a_client_cannot_choose_a_tenant_by_sending_the_header_itself() {
    let result = proxy_resolver().resolve(&request(Some("198.51.100.7"), Some("victim")));
    assert_eq!(result, Err(ResolveError::UntrustedHeader));
}

#[test]
fn no_header_from_anyone_is_not_a_tenant() {
    assert_eq!(
        proxy_resolver()
            .resolve(&request(Some("198.51.100.7"), None))
            .unwrap(),
        None
    );
}

#[test]
fn the_default_build_trusts_no_proxy() {
    let resolver = laravel_rust_tenancy_pro::resolver::build(ResolverKind::Header, "X-Tenant-Id");
    assert_eq!(
        resolver.resolve(&request(Some(PROXY), Some("acme"))),
        Err(ResolveError::UntrustedHeader)
    );
}

#[test]
fn a_duplicated_tenant_header_with_different_values_is_refused() {
    let result = proxy_resolver().resolve(&request_with(
        Some(PROXY),
        &[("x-tenant-id", "acme"), ("X-Tenant-Id", "victim")],
    ));
    assert_eq!(result, Err(ResolveError::AmbiguousHeader));
    // The order does not matter.
    let result = proxy_resolver().resolve(&request_with(
        Some(PROXY),
        &[("X-Tenant-Id", "victim"), ("x-tenant-id", "acme")],
    ));
    assert_eq!(result, Err(ResolveError::AmbiguousHeader));
}

#[test]
fn a_repeated_tenant_header_with_the_same_value_names_that_tenant() {
    let key = proxy_resolver()
        .resolve(&request_with(
            Some(PROXY),
            &[("x-tenant-id", "acme"), ("X-Tenant-Id", "acme")],
        ))
        .unwrap();
    assert_eq!(
        key,
        Some(TenantKey::Id(
            laravel_rust_tenancy_pro::TenantId::new("acme").unwrap()
        ))
    );
}

#[test]
fn a_duplicated_header_from_an_untrusted_peer_is_still_untrusted() {
    let result = proxy_resolver().resolve(&request_with(
        Some("198.51.100.7"),
        &[("x-tenant-id", "acme"), ("X-Tenant-Id", "victim")],
    ));
    assert_eq!(result, Err(ResolveError::UntrustedHeader));
}

#[test]
fn a_header_other_than_the_configured_one_is_not_a_tenant_even_from_a_client() {
    let result = proxy_resolver().resolve(&request_with(
        Some("198.51.100.7"),
        &[("X-Other", "victim")],
    ));
    assert_eq!(result, Ok(None));
}

#[test]
fn an_ipv4_mapped_peer_is_the_same_peer_as_the_plain_ipv4_proxy() {
    // Both sides are canonicalised, so `::ffff:10.0.0.1` is the trusted proxy `10.0.0.1`.
    let result = proxy_resolver().resolve(&request(Some("::ffff:10.0.0.1"), Some("acme")));
    assert_eq!(
        result,
        Ok(Some(TenantKey::Id(
            laravel_rust_tenancy_pro::TenantId::new("acme").unwrap()
        )))
    );
}

#[test]
fn an_ipv4_mapped_peer_of_an_untrusted_address_is_still_refused() {
    let result = proxy_resolver().resolve(&request(Some("::ffff:198.51.100.7"), Some("acme")));
    assert_eq!(result, Err(ResolveError::UntrustedHeader));
}

#[test]
fn tenant_pages_vary_on_the_configured_header_and_are_not_shared() {
    let headers = tenant_response_headers("X-Org");
    assert!(headers.contains(&("Vary", "Host, X-Forwarded-Host, X-Org".to_owned())));
    assert!(headers.contains(&("Cache-Control", "private, no-cache".to_owned())));
}
