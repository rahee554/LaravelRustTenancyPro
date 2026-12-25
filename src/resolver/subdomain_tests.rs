//! Unit tests for the subdomain resolver.

use super::*;
use crate::domain::DomainError;
use crate::resolver::{
    DEFAULT_RESERVED_NAMES, ResolverKind, ResolverOptions, build, build_trusted, build_with,
};

fn from_host(host: &str) -> RequestParts {
    RequestParts {
        host: Some(host.to_owned()),
        path: "/".to_owned(),
        ..RequestParts::default()
    }
}

fn resolver(bases: &str) -> Box<dyn TenantResolver> {
    let options = ResolverOptions::from_lists(bases, "", false).expect("valid lists");
    build_with(ResolverKind::Subdomain, "", &[], &options)
}

fn id(id: &str) -> Result<Option<TenantKey>, ResolveError> {
    Ok(Some(TenantKey::Id(TenantId::new(id).expect("valid id"))))
}

#[test]
fn one_label_below_a_base_is_the_tenant_id() {
    let resolver = resolver("example.com, Example.ORG.");
    for host in [
        "acme.example.com",
        "ACME.Example.Com",
        "acme.example.com.",
        "acme.example.com:8443",
        "acme.example.com.:8443",
        "acme.example.org",
    ] {
        assert_eq!(resolver.resolve(&from_host(host)), id("acme"), "{host}");
    }
}

#[test]
fn anything_but_one_label_below_a_base_is_refused() {
    let resolver = resolver("example.com");
    for host in [
        "example.com",
        "example.com.",
        "a.b.example.com",
        "evil-example.com",
        "acmeexample.com",
        "example.com.evil.com",
        "acme.example.com.evil.com",
        "acme.example.co",
        "acme.other.com",
        "localhost",
    ] {
        assert_eq!(
            resolver.resolve(&from_host(host)),
            Err(ResolveError::NoSubdomain),
            "{host}"
        );
    }
}

#[test]
fn an_ip_address_or_malformed_host_is_refused() {
    let resolver = resolver("example.com");
    for host in [
        "",
        "127.0.0.1",
        "10.0.0.1:80",
        "[::1]",
        "acme.example.com..",
        ".example.com",
        "acme..example.com",
        "acme.example.com:0",
        "acme.example.com/x",
        "user@acme.example.com",
        "a_b.example.com",
    ] {
        assert!(
            matches!(
                resolver.resolve(&from_host(host)),
                Err(ResolveError::BadHost(_))
            ),
            "{host:?}"
        );
    }
    assert_eq!(
        resolver.resolve(&RequestParts::default()),
        Err(ResolveError::BadHost(DomainError::Empty))
    );
}

#[test]
fn a_base_is_never_a_tenant_of_the_base_above_it() {
    let resolver = resolver("example.com,eu.example.com");
    assert_eq!(
        resolver.resolve(&from_host("eu.example.com")),
        Err(ResolveError::NoSubdomain)
    );
    assert_eq!(
        resolver.resolve(&from_host("acme.eu.example.com")),
        id("acme")
    );
}

#[test]
fn a_reserved_label_is_refused_in_any_case() {
    let resolver = resolver("example.com");
    for name in DEFAULT_RESERVED_NAMES {
        for label in [(*name).to_owned(), name.to_ascii_uppercase()] {
            assert_eq!(
                resolver.resolve(&from_host(&format!("{label}.example.com"))),
                Err(ResolveError::Reserved),
                "{label}"
            );
        }
    }
}

#[test]
fn the_label_of_a_central_domain_below_a_base_is_reserved() {
    let mut options =
        ResolverOptions::from_lists("example.com,example.org", "", true).expect("valid lists");
    options.central_domains =
        crate::domain::CentralDomains::parse(["Central.Example.com", "hq.other.com"])
            .expect("valid domains");
    let resolver = build_with(ResolverKind::Subdomain, "", &[], &options);
    for host in ["central.example.com", "central.example.org"] {
        assert_eq!(
            resolver.resolve(&from_host(host)),
            Err(ResolveError::Reserved),
            "{host}"
        );
    }
    // A central domain outside every base reserves nothing.
    assert_eq!(resolver.resolve(&from_host("hq.example.com")), id("hq"));
}

#[test]
fn without_a_base_domain_every_request_is_refused() {
    for resolver in [
        build(ResolverKind::Subdomain, ""),
        build_trusted(ResolverKind::Subdomain, "", &[]),
        resolver(""),
    ] {
        for host in ["acme.example.com", "acme.localhost"] {
            assert_eq!(
                resolver.resolve(&from_host(host)),
                Err(ResolveError::NoSubdomain),
                "{host}"
            );
        }
    }
}

#[test]
fn a_bad_list_entry_is_an_error_not_a_skipped_entry() {
    for bases in [
        "*.example.com",
        "example.com,10.0.0.1",
        "https://example.com",
    ] {
        let err = ResolverOptions::from_lists(bases, "", false).expect_err(bases);
        assert!(err.starts_with("TENANCY_PRO_BASE_DOMAINS"), "{err}");
    }
    let err = ResolverOptions::from_lists("", "www,a.b", false).expect_err("a dot");
    assert!(err.starts_with("TENANCY_PRO_RESERVED_NAMES"), "{err}");
}

#[test]
fn the_strategy_is_named_subdomain() {
    assert_eq!("subdomain".parse(), Ok(ResolverKind::Subdomain));
}
