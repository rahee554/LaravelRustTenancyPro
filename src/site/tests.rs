//! SITE-001-F1 at the framework-free layer: every refusal is the same canonical 404.

use super::*;
use crate::scope::scope_for_tests;
use crate::storage::StorageSettings;

fn canonical() -> SiteResponse {
    SiteResponse::not_found()
}

#[test]
fn the_not_found_response_is_the_canonical_constants() {
    let r = canonical();
    assert_eq!(r.status, NOT_FOUND_STATUS);
    assert_eq!(r.content_type, NOT_FOUND_CONTENT_TYPE);
    assert_eq!(r.headers, NOT_FOUND_HEADERS.to_vec());
    assert_eq!(r.body, NOT_FOUND_BODY);
}

#[test]
fn missing_context_and_unprofiled_tenant_get_identical_responses() {
    let source = MemorySiteSource::new();
    let unprofiled = serve_homepage(&source, &scope_for_tests("acme"));
    let no_context = serve_homepage_for(&source, None);
    assert_eq!(unprofiled, canonical());
    assert_eq!(no_context, canonical());
    assert_eq!(unprofiled, no_context);
}

#[test]
fn a_profiled_tenant_does_not_change_another_tenants_404() {
    let mut source = MemorySiteSource::new();
    source.insert(
        TenantId::new("acme").unwrap(),
        SiteProfile::new("Acme", "#fff", "#000").unwrap(),
    );
    assert_eq!(
        serve_homepage(&source, &scope_for_tests("acme")).status,
        200
    );
    assert_eq!(
        serve_homepage(&source, &scope_for_tests("globex")),
        canonical()
    );
}

#[test]
fn every_asset_refusal_is_the_canonical_404() {
    let scope = scope_for_tests("acme");
    let settings = StorageSettings::local();
    for rel in [
        "../x.png",
        "a\\b.png",
        "C:/x.png",
        "/etc/passwd",
        "CON.png",
        "a/nul.css",
        "missing.png",
        "no-extension",
        "x.exe",
        "a%2e%2e/b.png",
    ] {
        assert_eq!(serve_asset(&scope, &settings, rel), canonical(), "{rel}");
    }
}
