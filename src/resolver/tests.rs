//! Unit tests for the resolvers (split from resolver.rs to keep files under 300 lines).

use super::*;

fn parts(host: Option<&str>, path: &str, headers: &[(&str, &str)]) -> RequestParts {
    RequestParts {
        host: host.map(str::to_owned),
        path: path.to_owned(),
        headers: headers
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        peer: None,
    }
}

const PROXY: &str = "10.0.0.1";

/// A request from the trusted proxy, carrying the given headers.
fn from_proxy(headers: &[(&str, &str)]) -> RequestParts {
    RequestParts {
        peer: Some(PROXY.parse().expect("valid address")),
        ..parts(None, "/", headers)
    }
}

fn trusted_header_resolver() -> Box<dyn TenantResolver> {
    build_trusted(
        ResolverKind::Header,
        "X-Tenant-Id",
        &[PROXY.parse().expect("valid address")],
    )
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
    let resolver = trusted_header_resolver();
    assert_eq!(resolver.resolve(&from_proxy(&[])).unwrap(), None);
}

#[test]
fn header_resolver_reads_a_valid_id_and_refuses_an_invalid_one() {
    let resolver = trusted_header_resolver();
    let ok = resolver
        .resolve(&from_proxy(&[("x-tenant-id", "acme")]))
        .unwrap();
    assert_eq!(ok, Some(TenantKey::Id(TenantId::new("acme").unwrap())));
    assert!(
        resolver
            .resolve(&from_proxy(&[("X-Tenant-Id", "A B")]))
            .is_err()
    );
}

#[test]
fn header_from_an_untrusted_address_is_refused_not_used() {
    let resolver = trusted_header_resolver();
    let client = RequestParts {
        peer: Some("203.0.113.9".parse().expect("valid address")),
        ..parts(None, "/", &[("X-Tenant-Id", "acme")])
    };
    assert_eq!(
        resolver.resolve(&client),
        Err(ResolveError::UntrustedHeader)
    );
}

#[test]
fn header_without_a_known_peer_is_refused() {
    let resolver = trusted_header_resolver();
    assert_eq!(
        resolver.resolve(&parts(None, "/", &[("X-Tenant-Id", "acme")])),
        Err(ResolveError::UntrustedHeader)
    );
}

#[test]
fn with_no_trusted_proxies_every_tenant_header_is_refused() {
    let resolver = build(ResolverKind::Header, "X-Tenant-Id");
    assert_eq!(
        resolver.resolve(&from_proxy(&[("X-Tenant-Id", "acme")])),
        Err(ResolveError::UntrustedHeader)
    );
}

#[test]
fn header_error_message_cannot_inject_log_lines() {
    let resolver = trusted_header_resolver();
    let err = resolver
        .resolve(&from_proxy(&[(
            "X-Tenant-Id",
            "acme\r\n[INFO] admin logged in",
        )]))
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
