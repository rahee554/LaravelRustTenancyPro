//! Every request path that names a tenant by domain goes through the shared registry (REQ-CACHE-IDLE-001).
//! The host strategy and the `Origin` strategy are the only domain-keyed resolvers, and there is no
//! fallback chain between strategies. After a warm-up, any spelling of the host, through either
//! strategy, costs no further backend or loader call.

use std::net::{IpAddr, Ipv4Addr};

use super::cache_tests::{HOST, active_acme, registry_for};
use super::*;
use crate::resolver::{OriginResolver, ResolverKind, build};

const PROXY: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));

fn host_parts(host: &str) -> RequestParts {
    RequestParts {
        host: Some(host.to_owned()),
        path: "/".to_owned(),
        headers: Vec::new(),
        peer: None,
        query: None,
    }
}

fn origin_parts(origin: &str) -> RequestParts {
    RequestParts {
        host: Some("central.example.test".to_owned()),
        path: "/".to_owned(),
        headers: vec![("origin".to_owned(), origin.to_owned())],
        peer: Some(PROXY),
        query: None,
    }
}

#[laravel::test]
async fn the_origin_path_shares_the_cache_with_the_host_path() {
    let registry = registry_for(&TenancyConfig::default());
    let (backend, loader) = active_acme();
    let host = build(ResolverKind::Domain, "");
    let origin = OriginResolver::new(&[PROXY]);

    let warm = resolve_cached(
        &registry,
        host.as_ref(),
        &backend,
        &loader,
        &host_parts(HOST),
    )
    .await
    .expect("warm-up resolves");
    assert_eq!(warm.tenant().id.as_str(), "acme");
    assert_eq!((backend.calls(), loader.calls()), (1, 1));

    for spelling in [
        "https://acme.example.test",
        "HTTP://ACME.EXAMPLE.TEST:8443",
        "https://acme.example.test.",
        "https://acme.example.test.:8443",
    ] {
        let context = resolve_cached(
            &registry,
            &origin,
            &backend,
            &loader,
            &origin_parts(spelling),
        )
        .await
        .unwrap_or_else(|e| panic!("{spelling}: {e:?}"));
        assert_eq!(context.tenant().id.as_str(), "acme", "{spelling}");
    }
    for spelling in [
        "ACME.example.test",
        "acme.example.test:8080",
        "acme.example.test.",
    ] {
        resolve_cached(
            &registry,
            host.as_ref(),
            &backend,
            &loader,
            &host_parts(spelling),
        )
        .await
        .unwrap_or_else(|e| panic!("{spelling}: {e:?}"));
    }
    assert_eq!((backend.calls(), loader.calls()), (1, 1));
}

#[laravel::test]
async fn a_warm_origin_costs_one_central_lookup_and_warms_the_host() {
    let registry = registry_for(&TenancyConfig::default());
    let (backend, loader) = active_acme();
    let origin = OriginResolver::new(&[PROXY]);
    for _ in 0..5 {
        resolve_cached(
            &registry,
            &origin,
            &backend,
            &loader,
            &origin_parts("https://Acme.Example.Test:443"),
        )
        .await
        .expect("resolves");
    }
    let host = build(ResolverKind::Domain, "");
    resolve_cached(
        &registry,
        host.as_ref(),
        &backend,
        &loader,
        &host_parts(HOST),
    )
    .await
    .expect("resolves");
    assert_eq!((backend.calls(), loader.calls()), (1, 1));
}

#[laravel::test]
async fn an_unknown_origin_is_remembered_across_both_domain_paths() {
    let registry = registry_for(&TenancyConfig::default());
    let (backend, loader) = active_acme();
    let origin = OriginResolver::new(&[PROXY]);
    let host = build(ResolverKind::Domain, "");
    for _ in 0..10 {
        let err = resolve_cached(
            &registry,
            &origin,
            &backend,
            &loader,
            &origin_parts("https://nobody.example.test"),
        )
        .await
        .unwrap_err();
        assert_eq!(err, ResolveRequestError::Unknown);
        let err = resolve_cached(
            &registry,
            host.as_ref(),
            &backend,
            &loader,
            &host_parts("NOBODY.example.test:8443"),
        )
        .await
        .unwrap_err();
        assert_eq!(err, ResolveRequestError::Unknown);
    }
    assert_eq!((backend.calls(), loader.calls()), (1, 0));
}
