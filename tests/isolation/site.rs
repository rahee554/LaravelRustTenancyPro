//! Tenant homepage and assets. A tenant's page shows only its own profile, a tenant with no page
//! and an unknown tenant get the same 404, and an asset path cannot reach another tenant's root.

use laravel_rust_tenancy_pro::middleware::{
    NOT_FOUND_BODY, NOT_FOUND_CONTENT_TYPE, NOT_FOUND_STATUS,
};
use laravel_rust_tenancy_pro::site::{
    AssetError, MemorySiteSource, SiteProfile, SiteResponse, asset_path, serve_homepage_for,
};
use laravel_rust_tenancy_pro::storage::StorageSettings;
use laravel_rust_tenancy_pro::{TenantContext, TenantId};

use super::support::{ACME, GLOBEX, TITLE_ACME, TITLE_GLOBEX, active_context, scope_of};

fn profile(title: &str) -> SiteProfile {
    SiteProfile::new(title, "#1a2b3c", "#ffffff")
        .expect("profile")
        .with_section("About", "Welcome to our shop.")
        .expect("section")
}

fn source() -> MemorySiteSource {
    let mut source = MemorySiteSource::new();
    source.insert(TenantId::new(ACME).unwrap(), profile(TITLE_ACME));
    source.insert(TenantId::new(GLOBEX).unwrap(), profile(TITLE_GLOBEX));
    source
}

fn body(response: &SiteResponse) -> String {
    String::from_utf8_lossy(&response.body).into_owned()
}

fn assert_is_canonical_404(response: &SiteResponse) {
    assert_eq!(response.status, NOT_FOUND_STATUS);
    assert_eq!(response.content_type, NOT_FOUND_CONTENT_TYPE);
    assert_eq!(
        response.body, NOT_FOUND_BODY,
        "the 404 body is the canonical one"
    );
}

#[test]
fn each_tenant_sees_only_its_own_homepage() {
    let source = source();
    let acme: TenantContext = active_context(ACME);
    let globex: TenantContext = active_context(GLOBEX);

    let acme_page = serve_homepage_for(&source, Some(&acme));
    assert_eq!(acme_page.status, 200, "positive: acme page renders");
    assert!(
        body(&acme_page).contains(TITLE_ACME),
        "positive: acme title is shown"
    );
    assert!(
        !body(&acme_page).contains(TITLE_GLOBEX),
        "leak: globex title on acme's page"
    );

    let globex_page = serve_homepage_for(&source, Some(&globex));
    assert!(
        body(&globex_page).contains(TITLE_GLOBEX),
        "positive: globex title is shown"
    );
    assert!(
        !body(&globex_page).contains(TITLE_ACME),
        "leak: acme title on globex's page"
    );
}

#[test]
fn a_tenant_without_a_profile_and_an_unknown_request_get_the_same_404() {
    let mut with_acme = MemorySiteSource::new();
    with_acme.insert(TenantId::new(ACME).unwrap(), profile(TITLE_ACME));
    assert_eq!(
        serve_homepage_for(&with_acme, Some(&active_context(ACME))).status,
        200,
        "positive control"
    );
    let mut partial = MemorySiteSource::new();
    partial.insert(TenantId::new(ACME).unwrap(), profile(TITLE_ACME));
    let globex: TenantContext = active_context(GLOBEX);

    let no_profile = serve_homepage_for(&partial, Some(&globex));
    let unknown = serve_homepage_for(&partial, None);
    assert_is_canonical_404(&no_profile);
    assert_is_canonical_404(&unknown);
    assert_eq!(
        no_profile.headers, unknown.headers,
        "the 404s are indistinguishable"
    );
    assert!(
        !body(&no_profile).contains(TITLE_ACME),
        "leak: acme's profile on globex's 404"
    );
}

#[test]
fn profile_text_is_escaped_so_one_tenant_cannot_script_another_page() {
    let mut hostile = MemorySiteSource::new();
    let payload = "<script>steal()</script>";
    hostile.insert(TenantId::new(ACME).unwrap(), profile(payload));
    let acme: TenantContext = active_context(ACME);
    let page = body(&serve_homepage_for(&hostile, Some(&acme)));
    assert!(
        !page.contains("<script>steal()"),
        "a raw script tag reached the page"
    );
    assert!(
        page.contains("&lt;script&gt;"),
        "positive: the title is escaped: {page}"
    );
}

#[test]
fn asset_paths_stay_inside_the_requesting_tenant() {
    let storage = StorageSettings::local();
    let acme = scope_of(&active_context(ACME));
    let globex = scope_of(&active_context(GLOBEX));

    let own = asset_path(&acme, &storage, "logo.png").expect("positive: own logo resolves");
    assert!(
        own.components().any(|c| c.as_os_str() == ACME),
        "positive: under acme's root"
    );
    assert!(
        !own.components().any(|c| c.as_os_str() == GLOBEX),
        "leak: globex in acme's path"
    );

    for escape in [
        "../globex/logo.png",
        "../../globex/logo.png",
        "/globex/logo.png",
        "C:/globex/logo.png",
        "..\\globex\\logo.png",
        "../database/logo.png",
        "../backups/logo.png",
    ] {
        assert!(
            matches!(
                asset_path(&acme, &storage, escape),
                Err(AssetError::Path(_))
            ),
            "leak: asset {escape} escaped acme's root"
        );
    }
    // Globex's own logo resolves under globex, never acme.
    let g = asset_path(&globex, &storage, "logo.png").expect("globex logo");
    assert!(g.components().any(|c| c.as_os_str() == GLOBEX));
    assert!(!g.components().any(|c| c.as_os_str() == ACME));
}
