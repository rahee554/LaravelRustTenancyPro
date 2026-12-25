//! Unit tests for the path resolver.

use super::*;
use crate::resolver::{DEFAULT_RESERVED_NAMES, ResolverKind, ResolverOptions, build, build_with};

fn at(path: &str) -> RequestParts {
    RequestParts {
        path: path.to_owned(),
        ..RequestParts::default()
    }
}

fn id(id: &str) -> Result<Option<TenantKey>, ResolveError> {
    Ok(Some(TenantKey::Id(TenantId::new(id).expect("valid id"))))
}

#[test]
fn only_one_leading_slash_is_skipped() {
    for path in ["/acme", "/acme/", "/acme//x"] {
        assert_eq!(PathResolver.resolve(&at(path)), id("acme"), "{path}");
    }
    for path in ["", "/", "//", "//acme", "///acme/orders"] {
        assert_eq!(
            PathResolver.resolve(&at(path)),
            Err(ResolveError::NoTenantInPath),
            "{path:?}"
        );
    }
}

#[test]
fn encoded_characters_and_dot_segments_are_not_interpreted() {
    for path in [
        "/%61cme",
        "/acme%2Forders",
        "/%2e%2e/acme",
        "/%2Facme",
        "/./acme",
        "/../acme",
        "/.%2e/acme",
        "/%61pi",
    ] {
        assert_eq!(
            PathResolver.resolve(&at(path)),
            Err(ResolveError::NoTenantInPath),
            "{path}"
        );
    }
    assert_eq!(PathResolver.resolve(&at("/acme/../globex")), id("acme"));
}

#[test]
fn the_admin_consoles_segment_is_no_tenant_even_with_an_empty_list() {
    let empty = ReservedPathResolver::new(ReservedNames::only::<_, &str>([]));
    for path in ["/tenancy-pro", "/tenancy-pro/tenants", "/Tenancy-Pro/x"] {
        assert_eq!(
            empty.resolve(&at(path)),
            Err(ResolveError::Reserved),
            "{path}"
        );
    }
    assert_eq!(empty.resolve(&at("/tenancy-pros")), id("tenancy-pros"));
}

#[test]
fn a_default_reserved_name_is_refused_in_any_case_by_every_constructor() {
    let built = build(ResolverKind::Path, "");
    let configured = build_with(ResolverKind::Path, "", &[], &ResolverOptions::default());
    let plain = ReservedPathResolver::default();
    for name in DEFAULT_RESERVED_NAMES {
        for path in [
            format!("/{name}"),
            format!("/{name}/orders"),
            format!("/{}/x", name.to_ascii_uppercase()),
        ] {
            for resolver in [
                &PathResolver as &dyn TenantResolver,
                built.as_ref(),
                configured.as_ref(),
                &plain,
            ] {
                assert_eq!(
                    resolver.resolve(&at(&path)),
                    Err(ResolveError::Reserved),
                    "{path}"
                );
            }
        }
    }
    // Only the whole segment counts.
    assert_eq!(PathResolver.resolve(&at("/apis")), id("apis"));
    assert_eq!(PathResolver.resolve(&at("/acme/api")), id("acme"));
}

#[test]
fn the_application_can_extend_or_replace_the_reserved_names() {
    let resolver = |reserved: &str, replace| {
        let options = ResolverOptions::from_lists("", reserved, replace).expect("valid lists");
        build_with(ResolverKind::Path, "", &[], &options)
    };
    let extended = resolver(" Billing , docs,", false);
    for path in ["/billing", "/docs", "/api"] {
        assert_eq!(
            extended.resolve(&at(path)),
            Err(ResolveError::Reserved),
            "{path}"
        );
    }
    let replaced = resolver("billing", true);
    assert_eq!(
        replaced.resolve(&at("/billing")),
        Err(ResolveError::Reserved)
    );
    assert_eq!(replaced.resolve(&at("/api")), id("api"));
    assert_eq!(resolver("", true).resolve(&at("/admin")), id("admin"));
}
