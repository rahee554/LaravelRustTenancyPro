//! Site hardening (SITE-001 review fixes): CSP, length caps, logo types, device names, size cap.

use std::convert::Infallible;
use std::future::Future;
use std::path::PathBuf;
use std::task::{Context, Poll, Waker};

use laravel_rust_tenancy_pro::queue::{JobPolicy, run_in_tenant};
use laravel_rust_tenancy_pro::scope::TenantScope;
use laravel_rust_tenancy_pro::site::{
    MemorySiteSource, SiteError, SiteProfile, SiteResponse, serve_asset, serve_homepage,
};
use laravel_rust_tenancy_pro::storage::StorageSettings;
use laravel_rust_tenancy_pro::{
    DatabaseName, Secret, Tenant, TenantContext, TenantDatabase, TenantId, TenantStatus,
};

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

fn tenant(id: &str, status: TenantStatus) -> Tenant {
    Tenant {
        id: TenantId::new(id).unwrap(),
        status,
        database: TenantDatabase {
            host: "localhost".into(),
            name: DatabaseName::new("t").unwrap(),
            username: "u".into(),
            password: Secret::new("p"),
            engine: None,
        },
    }
}

fn context(id: &str, status: TenantStatus) -> Option<TenantContext> {
    let t = tenant(id, status);
    block_on(run_in_tenant(
        Some(id),
        JobPolicy::default(),
        |_| async { Ok::<_, Infallible>(Some(t)) },
        |ctx| async move { ctx },
    ))
    .ok()
}

fn scope(id: &str) -> TenantScope {
    TenantScope::of(&context(id, TenantStatus::Active).unwrap()).unwrap()
}

fn base(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("af-mt-site-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn source() -> MemorySiteSource {
    let mut s = MemorySiteSource::new();
    s.insert(
        TenantId::new("acme").unwrap(),
        SiteProfile::new("Acme Anvils", "#ff0000", "#fff")
            .unwrap()
            .with_logo("brand/logo.png")
            .unwrap()
            .with_section("About", "ACME-CANARY-TEXT")
            .unwrap(),
    );
    s.insert(
        TenantId::new("globex").unwrap(),
        SiteProfile::new("Globex Corp", "#00ff00", "#000000")
            .unwrap()
            .with_section("Mission", "GLOBEX-CANARY-TEXT")
            .unwrap(),
    );
    s
}

#[test]
fn homepage_csp_forbids_framing_base_and_forms() {
    let r = serve_homepage(&source(), &scope("acme"));
    let csp = r
        .headers
        .iter()
        .find(|(k, _)| *k == "Content-Security-Policy")
        .unwrap()
        .1;
    for d in [
        "frame-ancestors 'none'",
        "base-uri 'none'",
        "form-action 'none'",
    ] {
        assert!(csp.contains(d), "{d}");
    }
}

#[test]
fn tenant_text_is_length_capped() {
    let long = "x".repeat(121);
    assert_eq!(
        SiteProfile::new(&long, "#fff", "#fff").unwrap_err(),
        SiteError::TooLong
    );
    let p = SiteProfile::new(&"x".repeat(120), "#fff", "#fff").unwrap();
    assert_eq!(
        p.clone().with_section(&long, "b").unwrap_err(),
        SiteError::TooLong
    );
    assert_eq!(
        p.clone().with_section("h", &"b".repeat(4001)).unwrap_err(),
        SiteError::TooLong
    );
    assert!(p.clone().with_section("h", &"b".repeat(4000)).is_ok());
    let mut full = p;
    for _ in 0..20 {
        full = full.with_section("h", "b").unwrap();
    }
    assert_eq!(
        full.with_section("h", "b").unwrap_err(),
        SiteError::TooManySections
    );
}

#[test]
fn logo_extension_must_be_allowed() {
    let p = SiteProfile::new("T", "#fff", "#fff").unwrap();
    for bad in ["logo.exe", "png", ".png", "brand/png", "logo"] {
        assert_eq!(
            p.clone().with_logo(bad).unwrap_err(),
            SiteError::BadLogoType,
            "{bad}"
        );
    }
    assert!(p.with_logo("brand/logo.PNG").is_ok());
}

#[test]
fn stream_dot_space_and_device_names_fail_closed() {
    let base = base("failclosed");
    let settings = StorageSettings::Local { base: base.clone() };
    let dir = base.join("acme/files");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("png"), "NOEXT").unwrap();
    std::fs::write(dir.join("CON.png"), "DEV").unwrap();
    let a = scope("acme");
    for bad in [
        "a.png:stream",
        "logo.png.",
        "logo.png ",
        "CON.png",
        "con.png",
        "png",
        ".png",
    ] {
        assert_eq!(
            serve_asset(&a, &settings, bad),
            SiteResponse::not_found(),
            "{bad}"
        );
    }
}

#[test]
fn oversized_asset_is_refused() {
    let base = base("big");
    let settings = StorageSettings::Local { base: base.clone() };
    let dir = base.join("acme/files");
    std::fs::create_dir_all(&dir).unwrap();
    let f = std::fs::File::create(dir.join("big.png")).unwrap();
    f.set_len(laravel_rust_tenancy_pro::site::MAX_ASSET_BYTES + 1)
        .unwrap();
    assert_eq!(
        serve_asset(&scope("acme"), &settings, "big.png"),
        SiteResponse::not_found()
    );
}
