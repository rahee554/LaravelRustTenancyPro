//! Per-tenant homepage and assets (SITE-001): own data only, no traversal, uniform 404.

use std::convert::Infallible;
use std::future::Future;
use std::path::PathBuf;
use std::task::{Context, Poll, Waker};

use laravel_rust_tenancy_pro::queue::{JobPolicy, run_in_tenant};
use laravel_rust_tenancy_pro::scope::TenantScope;
use laravel_rust_tenancy_pro::site::{
    AssetError, FileSiteSource, MemorySiteSource, SiteError, SiteProfile, SiteResponse, asset_path,
    serve_asset, serve_homepage, serve_homepage_for,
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

fn text(r: &SiteResponse) -> String {
    String::from_utf8(r.body.clone()).unwrap()
}

#[test]
fn homepage_renders_the_tenants_own_data() {
    let r = serve_homepage(&source(), &scope("acme"));
    let html = text(&r);
    assert_eq!(r.status, 200);
    assert!(html.contains("<title>Acme Anvils</title>"));
    assert!(html.contains("ACME-CANARY-TEXT"));
    assert!(html.contains("#ff0000"));
    assert!(html.contains("/site/assets/brand/logo.png"));
}

#[test]
fn canary_tenant_a_never_shows_tenant_b() {
    let src = source();
    let a = text(&serve_homepage(&src, &scope("acme")));
    let b = text(&serve_homepage(&src, &scope("globex")));
    for needle in ["Globex", "GLOBEX-CANARY-TEXT", "#00ff00"] {
        assert!(!a.contains(needle), "acme page leaked {needle}");
    }
    for needle in ["Acme", "ACME-CANARY-TEXT", "#ff0000", "logo.png"] {
        assert!(!b.contains(needle), "globex page leaked {needle}");
    }
}

#[test]
fn missing_context_and_missing_profile_get_the_same_site_404() {
    let src = source();
    // Scope only: a suspended tenant yields no context here, which is simulated as a missing
    // context (`None`). This does not exercise the middleware's own responses.
    assert!(context("acme", TenantStatus::Suspended).is_none());
    let no_context = serve_homepage_for(&src, None);
    // Active tenant with no profile in the site data.
    let unprofiled = serve_homepage(&src, &scope("nobody"));
    let live = context("acme", TenantStatus::Active).unwrap();
    assert_eq!(serve_homepage_for(&src, Some(&live)).status, 200);
    assert_eq!(no_context, SiteResponse::not_found());
    assert_eq!(unprofiled, SiteResponse::not_found());
    assert_eq!(no_context.status, 404);
}

#[test]
fn tenant_text_is_html_escaped() {
    let mut s = MemorySiteSource::new();
    s.insert(
        TenantId::new("acme").unwrap(),
        SiteProfile::new("<script>alert(1)</script>", "#abc", "#def")
            .unwrap()
            .with_section("\"><img src=x onerror=1>", "a & b <b>")
            .unwrap(),
    );
    let html = text(&serve_homepage(&s, &scope("acme")));
    assert!(!html.contains("<script>"));
    assert!(!html.contains("<img src=x"));
    assert!(html.contains("&lt;script&gt;"));
    assert!(html.contains("a &amp; b &lt;b&gt;"));
}

#[test]
fn bad_colours_and_logo_paths_are_refused() {
    for bad in [
        "red",
        "#12",
        "#ggg",
        "#fff;}</style>",
        "url(x)",
        "#1234567",
        "",
    ] {
        assert_eq!(
            SiteProfile::new("T", bad, "#fff").unwrap_err(),
            SiteError::BadColour
        );
    }
    assert_eq!(
        SiteProfile::new(" ", "#fff", "#fff").unwrap_err(),
        SiteError::EmptyTitle
    );
    let p = SiteProfile::new("T", "#fff", "#fff").unwrap();
    for bad in ["../x.png", "/etc/passwd", "a\\b.png", "C:x.png"] {
        assert!(matches!(
            p.clone().with_logo(bad),
            Err(SiteError::BadLogo(_))
        ));
    }
}

#[test]
fn assets_come_only_from_the_tenant_root() {
    let base = base("assets");
    let settings = StorageSettings::Local { base: base.clone() };
    for (id, body) in [("acme", "ACME-LOGO"), ("globex", "GLOBEX-LOGO")] {
        let dir = base.join(id).join("files/brand");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("logo.png"), body).unwrap();
    }
    std::fs::write(base.join("secret.png"), "OUTSIDE").unwrap();
    let a = scope("acme");
    let r = serve_asset(&a, &settings, "brand/logo.png");
    assert_eq!((r.status, r.body), (200, b"ACME-LOGO".to_vec()));
    assert_eq!(
        asset_path(&a, &settings, "brand/logo.png").unwrap(),
        base.join("acme/files/brand/logo.png")
    );
    // Traversal, absolute, sibling tenant, disallowed type, missing: all the same 404.
    for bad in [
        "../secret.png",
        "../globex/brand/logo.png",
        "brand/../../secret.png",
        "/secret.png",
        "..\\secret.png",
        "brand/%2e%2e/x.png",
        "brand/logo.png/..",
        "brand/nope.png",
        "brand/logo.exe",
        "",
    ] {
        assert_eq!(
            serve_asset(&a, &settings, bad),
            SiteResponse::not_found(),
            "{bad}"
        );
    }
    assert!(matches!(
        asset_path(&a, &settings, "../secret.png"),
        Err(AssetError::Path(_))
    ));
}

#[cfg(unix)]
#[test]
fn symlink_out_of_the_tenant_root_is_refused() {
    let base = base("symlink");
    let settings = StorageSettings::Local { base: base.clone() };
    std::fs::create_dir_all(base.join("acme/files")).unwrap();
    std::fs::write(base.join("secret.png"), "OUTSIDE").unwrap();
    std::os::unix::fs::symlink(base.join("secret.png"), base.join("acme/files/link.png")).unwrap();
    assert_eq!(
        serve_asset(&scope("acme"), &settings, "link.png"),
        SiteResponse::not_found()
    );
}

#[test]
fn file_source_reads_only_the_tenants_own_profile() {
    let base = base("file-source");
    let settings = StorageSettings::Local { base: base.clone() };
    for (id, title) in [("acme", "Acme File"), ("globex", "Globex File")] {
        let dir = base.join(id).join("files/site");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("profile.txt"),
            format!(
                "title: {title}
primary: #f00
background: #fff
section: H | {id}-body
"
            ),
        )
        .unwrap();
    }
    // A tenant with a broken profile and one with none both get the canonical 404.
    std::fs::create_dir_all(base.join("broken/site")).unwrap();
    std::fs::write(
        base.join("broken/site/profile.txt"),
        "title: x
primary: red
",
    )
    .unwrap();
    let src = FileSiteSource::new(settings);
    let a = text(&serve_homepage(&src, &scope("acme")));
    assert!(a.contains("Acme File") && a.contains("acme-body"));
    assert!(!a.contains("Globex") && !a.contains("globex-body"));
    assert_eq!(
        serve_homepage(&src, &scope("broken")),
        SiteResponse::not_found()
    );
    assert_eq!(
        serve_homepage(&src, &scope("nobody")),
        SiteResponse::not_found()
    );
}
