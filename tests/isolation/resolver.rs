//! Tenant identification by domain, path and header. A request names one tenant, and no spelling,
//! forged header or malformed host turns it into another tenant's key.

use std::net::IpAddr;

use laravel_rust_tenancy_pro::TenantId;
use laravel_rust_tenancy_pro::domain::{Domain, DomainError};
use laravel_rust_tenancy_pro::resolver::{
    RequestParts, ResolveError, ResolverKind, TenantKey, build, build_trusted,
    tenant_response_headers,
};

use super::support::{ACME, GLOBEX};

fn host(h: Option<&str>) -> RequestParts {
    RequestParts {
        host: h.map(str::to_owned),
        path: "/".into(),
        headers: Vec::new(),
        peer: None,
        query: None,
    }
}

fn by_domain(h: &str) -> Result<Option<TenantKey>, ResolveError> {
    build(ResolverKind::Domain, "x-tenant").resolve(&host(Some(h)))
}

fn domain(h: &str) -> TenantKey {
    TenantKey::Domain(Domain::parse(h).expect("valid domain"))
}

fn acme_domain() -> String {
    format!("{ACME}.example.com")
}

fn globex_domain() -> String {
    format!("{GLOBEX}.example.com")
}

#[test]
fn domain_names_its_own_tenant_and_no_other() {
    let acme = by_domain(&acme_domain()).unwrap();
    assert_eq!(
        acme,
        Some(domain(&acme_domain())),
        "positive: acme host -> acme key"
    );
    assert_ne!(
        acme,
        Some(domain(&globex_domain())),
        "leak: acme host is not globex"
    );
}

#[test]
fn host_spellings_of_one_tenant_resolve_to_one_key() {
    let want = Some(domain(&acme_domain()));
    for spelling in [
        "ACME.example.com",
        "Acme.Example.COM",
        "acme.example.com.",
        "acme.example.com:8443",
        "ACME.example.com.:443",
    ] {
        assert_eq!(by_domain(spelling).unwrap(), want, "spelling {spelling}");
    }
}

#[test]
fn idn_host_normalizes_to_punycode_and_homoglyph_is_a_different_tenant() {
    // Same host in IDN and punycode form: one tenant.
    let unicode = by_domain("bücher.example").unwrap();
    let ascii = by_domain("xn--bcher-kva.example").unwrap();
    assert_eq!(unicode, ascii, "positive: IDN and punycode spellings agree");

    // A Cyrillic 'а' (U+0430) in place of Latin 'a' is not the acme host. Its punycode differs,
    // so the homoglyph cannot reach acme's data.
    let homoglyph = by_domain("\u{0430}cme.example.com").unwrap();
    assert_ne!(
        homoglyph,
        Some(domain(&acme_domain())),
        "leak: homoglyph is not acme"
    );
    match homoglyph {
        Some(TenantKey::Domain(d)) => assert!(d.as_str().starts_with("xn--"), "punycode: {d}"),
        other => panic!("expected a domain key, got {other:?}"),
    }
}

#[test]
fn forged_or_malformed_hosts_are_refused_not_mapped() {
    assert_eq!(
        by_domain(&acme_domain()).unwrap(),
        Some(domain(&acme_domain())),
        "positive control"
    );
    let refused = [
        "acme.example.com@globex.example.com",
        "acme.example.com/../globex",
        "acme.example.com\\..\\globex",
        "*.example.com",
        "[::1]",
        "acme.example.com:80:443",
        "acme example.com",
        "acme.example.com\r\nX-Tenant: globex",
        "",
    ];
    for bad in refused {
        assert!(
            matches!(by_domain(bad), Err(ResolveError::BadHost(_))),
            "host {bad:?} must be refused"
        );
    }
    assert!(matches!(
        build(ResolverKind::Domain, "x-tenant").resolve(&host(None)),
        Err(ResolveError::BadHost(DomainError::Empty))
    ));
}

#[test]
fn path_names_one_tenant_segment_and_refuses_traversal() {
    let path = |p: &str| {
        build(ResolverKind::Path, "x-tenant").resolve(&RequestParts {
            host: None,
            path: p.into(),
            headers: Vec::new(),
            peer: None,
            query: None,
        })
    };
    assert_eq!(
        path("/acme/orders").unwrap(),
        Some(TenantKey::Id(TenantId::new(ACME).unwrap())),
        "positive: first segment is the tenant"
    );
    for bad in [
        "/",
        "",
        "/Acme/orders",
        "/../globex/orders",
        "/%2e%2e/globex",
        "/acme%2F..%2Fglobex",
        "/..",
    ] {
        assert_eq!(path(bad), Err(ResolveError::NoTenantInPath), "path {bad:?}");
    }
    assert_ne!(
        path("/acme/x").unwrap(),
        Some(TenantKey::Id(TenantId::new(GLOBEX).unwrap())),
        "leak: acme path is not globex"
    );
}

fn header_request(peer: Option<&str>, values: &[&str]) -> RequestParts {
    RequestParts {
        host: None,
        path: "/".into(),
        headers: values
            .iter()
            .map(|v| ("X-Tenant".to_owned(), (*v).to_owned()))
            .collect(),
        peer: peer.map(|p| p.parse::<IpAddr>().unwrap()),
        query: None,
    }
}

#[test]
fn forged_tenant_header_from_an_untrusted_peer_is_refused() {
    assert!(
        build_trusted(
            ResolverKind::Header,
            "x-tenant",
            &["10.0.0.1".parse().unwrap()]
        )
        .resolve(&header_request(Some("10.0.0.1"), &[ACME]))
        .is_ok(),
        "positive control"
    );
    let resolver = build_trusted(
        ResolverKind::Header,
        "x-tenant",
        &["10.0.0.1".parse().unwrap()],
    );
    // A client sends the header straight to the app, from its own address.
    let forged = header_request(Some("203.0.113.9"), &[GLOBEX]);
    assert_eq!(
        resolver.resolve(&forged),
        Err(ResolveError::UntrustedHeader)
    );
    // No peer information at all: refused too.
    let no_peer = header_request(None, &[GLOBEX]);
    assert_eq!(
        resolver.resolve(&no_peer),
        Err(ResolveError::UntrustedHeader)
    );
    // With no trusted proxies configured, even the default build refuses it.
    let none_trusted = build(ResolverKind::Header, "x-tenant");
    assert_eq!(
        none_trusted.resolve(&header_request(Some("10.0.0.1"), &[GLOBEX])),
        Err(ResolveError::UntrustedHeader)
    );
}

#[test]
fn tenant_header_from_a_trusted_proxy_names_the_tenant() {
    let resolver = build_trusted(
        ResolverKind::Header,
        "x-tenant",
        &["10.0.0.1".parse().unwrap()],
    );
    let trusted = header_request(Some("10.0.0.1"), &[ACME]);
    assert_eq!(
        resolver.resolve(&trusted).unwrap(),
        Some(TenantKey::Id(TenantId::new(ACME).unwrap()))
    );
    // An IPv4-mapped IPv6 peer is the same proxy.
    let mapped = header_request(Some("::ffff:10.0.0.1"), &[ACME]);
    assert_eq!(
        resolver.resolve(&mapped).unwrap(),
        Some(TenantKey::Id(TenantId::new(ACME).unwrap()))
    );
}

#[test]
fn conflicting_tenant_headers_from_a_trusted_proxy_are_refused() {
    let resolver = build_trusted(
        ResolverKind::Header,
        "x-tenant",
        &["10.0.0.1".parse().unwrap()],
    );
    // A proxy and this crate could pick different values. Refuse rather than guess.
    let conflict = header_request(Some("10.0.0.1"), &[ACME, GLOBEX]);
    assert_eq!(
        resolver.resolve(&conflict),
        Err(ResolveError::AmbiguousHeader)
    );
    // Identical repeats are not a conflict.
    let repeat = header_request(Some("10.0.0.1"), &[ACME, ACME]);
    assert_eq!(
        resolver.resolve(&repeat).unwrap(),
        Some(TenantKey::Id(TenantId::new(ACME).unwrap()))
    );
}

#[test]
fn malformed_or_absent_tenant_header_never_names_a_tenant() {
    let ok = build_trusted(
        ResolverKind::Header,
        "x-tenant",
        &["10.0.0.1".parse().unwrap()],
    );
    assert!(
        ok.resolve(&header_request(Some("10.0.0.1"), &[ACME]))
            .unwrap()
            .is_some(),
        "positive control"
    );
    let resolver = build_trusted(
        ResolverKind::Header,
        "x-tenant",
        &["10.0.0.1".parse().unwrap()],
    );
    for bad in ["Acme", "acme globex", "../globex", ""] {
        let req = header_request(Some("10.0.0.1"), &[bad]);
        assert!(
            matches!(resolver.resolve(&req), Err(ResolveError::BadHeader(_))),
            "header {bad:?} must be refused"
        );
    }
    // No header at all is `Ok(None)`: the caller decides, and it must fail closed (see the
    // resolve_request tests).
    let absent = header_request(Some("10.0.0.1"), &[]);
    assert_eq!(resolver.resolve(&absent).unwrap(), None);
}

#[test]
fn tenant_responses_vary_on_host_and_tenant_header() {
    let headers = tenant_response_headers("X-Tenant");
    let vary = headers.iter().find(|(k, _)| *k == "Vary").unwrap();
    assert!(
        vary.1.contains("Host") && vary.1.contains("X-Tenant"),
        "vary: {}",
        vary.1
    );
    let cache = headers.iter().find(|(k, _)| *k == "Cache-Control").unwrap();
    assert!(
        cache.1.contains("private"),
        "shared caches must not store tenant pages"
    );
}
