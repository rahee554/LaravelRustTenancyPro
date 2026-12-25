//! The package's homepage on tenant domains: own row only, a gap filler, and off looks unknown.
#![cfg(all(feature = "laravel", feature = "sqlite"))]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::container::Registrar;
use laravel::db::{self, Values, col};
use laravel::foundation::ServiceProvider;
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests, TestResponse};
use laravel_rust_tenancy_pro::scope::TenantScope;
use laravel_rust_tenancy_pro::site::{SiteProfile, SiteSource};
use laravel_rust_tenancy_pro::storage::StorageSettings;
use laravel_rust_tenancy_pro::{CentralDomains, TenancyServiceProvider};

const APP_KEY: &str = "base64:bWFkZS11cC1rZXktZm9yLWNvbnNvbGUtdGVzdHMtMzI=";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("tp_site_central_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(path.join("tenants/alpha/files/brand")).expect("folders");
        std::fs::write(
            path.join("tenants/alpha/files/brand/logo.png"),
            b"alpha-logo",
        )
        .expect("logo");
        std::fs::write(path.join("tenants/alpha/files/brand/other.png"), b"private").expect("file");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An application's own source, which wins over the registry.
struct Own;

impl SiteSource for Own {
    fn profile(&self, _: &TenantScope) -> Option<SiteProfile> {
        SiteProfile::new("From the application", "#000", "#fff").ok()
    }
}

struct RegistersOwn;

impl ServiceProvider for RegistersOwn {
    fn register(&self, app: &mut Registrar) {
        app.instance_as::<dyn SiteSource + Send + Sync>(Arc::new(Own));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum With {
    Nothing,
    OwnRoute,
    OwnSource,
}

async fn app(scratch: &Scratch, with: With) -> Application {
    let file = scratch.0.join("central.sqlite");
    let storage = StorageSettings::Local {
        base: scratch.0.join("tenants"),
    };
    let base = scratch.0.clone();
    let central = CentralDomains::parse(["admin.test"]).expect("a domain");
    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_env("APP_KEY", APP_KEY)
        .with_config(move |config, _| {
            let options = SqliteOptions::new().filename(&file).create_if_missing(true);
            config
                .database
                .connections
                .insert("central".into(), ConnectionConfig::sqlite(options));
            config.database.default = "central".into();
            config.app.base_path = base.clone();
        })
        .with_providers(move |providers| {
            providers.add(TenancyServiceProvider::new().with_homepage(&central, storage));
            if with == With::OwnSource {
                providers.add(RegistersOwn);
            }
        })
        .with_routing(move |routing, _| {
            if with == With::OwnRoute {
                routing.routes(|route| {
                    route.get("/", || async { "the application's own page" });
                });
            }
        })
        .create();
    app.boot().await.expect("boots");
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.scope(async || {
        for (id, status, on) in [
            ("alpha", "active", true),
            ("bravo", "active", true),
            ("off", "active", false),
            ("frozen", "suspended", true),
            ("resting", "inactive", true),
            ("console", "active", true),
        ] {
            let title = format!("{id} home");
            let data = serde_json::json!({ "homepage": { "revision": 1, "page": {
                "title": title, "primary": "#000", "background": "#fff",
                "logo": "brand/logo.png", "sections": [] } } });
            let conn = db::connection("central").expect("central");
            let row = Values::new()
                .set("id", id)
                .set("database", id)
                .set("status", status)
                .set("has_homepage", on)
                .set("data", data.to_string());
            conn.table("tenants").insert(row).await.expect("a tenant");
            let host = match id {
                "console" => "admin.test".to_owned(),
                id => format!("{id}.test"),
            };
            let row = Values::new().set("domain", host).set("tenant_id", id);
            conn.table("domains").insert(row).await.expect("a domain");
        }
    })
    .await;
    app
}

async fn get(app: &Application, host: &str, path: &str) -> TestResponse {
    app.get(format!("https://{host}{path}").as_str()).await
}

#[laravel::test]
async fn each_domain_shows_only_its_own_tenant() {
    let scratch = Scratch::new();
    let app = app(&scratch, With::Nothing).await;
    for (id, other) in [("alpha", "bravo"), ("bravo", "alpha")] {
        let page = get(&app, &format!("{id}.test"), "/").await;
        assert_eq!(page.status().as_u16(), 200);
        let text = page.text();
        assert!(text.contains(&format!("{id} home")), "{text}");
        assert!(!text.contains(&format!("{other} home")), "{text}");
    }
}

#[laravel::test]
async fn off_inactive_suspended_and_central_look_like_an_unknown_host() {
    let scratch = Scratch::new();
    let app = app(&scratch, With::Nothing).await;
    let unknown = get(&app, "nobody.test", "/").await;
    assert_eq!(unknown.status().as_u16(), 404);
    for host in ["off.test", "frozen.test", "resting.test", "admin.test"] {
        let page = get(&app, host, "/").await;
        assert_eq!(page.status().as_u16(), 404, "{host}");
        assert_eq!(page.text(), unknown.text(), "{host}");
        let logo = get(&app, host, "/site/assets/brand/logo.png").await;
        assert_eq!(logo.status().as_u16(), 404, "{host}");
    }
}

#[laravel::test]
async fn a_change_shows_at_once() {
    let scratch = Scratch::new();
    let app = app(&scratch, With::Nothing).await;
    assert_eq!(get(&app, "off.test", "/").await.status().as_u16(), 404);
    app.scope(async || {
        db::connection("central")
            .expect("central")
            .table("tenants")
            .filter(col("id").eq("off"))
            .update(Values::new().set("has_homepage", true))
            .await
            .expect("updates");
    })
    .await;
    assert_eq!(get(&app, "off.test", "/").await.status().as_u16(), 200);
}

#[laravel::test]
async fn only_the_logo_is_published_and_only_on_its_own_host() {
    let scratch = Scratch::new();
    let app = app(&scratch, With::Nothing).await;
    let logo = get(&app, "alpha.test", "/site/assets/brand/logo.png").await;
    assert_eq!(logo.status().as_u16(), 200);
    assert_eq!(logo.text(), "alpha-logo");
    for (host, path) in [
        ("alpha.test", "/site/assets/brand/other.png"),
        ("alpha.test", "/site/assets/%2e%2e/files/brand/logo.png"),
        ("bravo.test", "/site/assets/brand/logo.png"),
    ] {
        let response = get(&app, host, path).await;
        assert_eq!(response.status().as_u16(), 404, "{host}{path}");
    }
}

#[laravel::test]
async fn the_applications_own_root_route_is_never_replaced() {
    let scratch = Scratch::new();
    let app = app(&scratch, With::OwnRoute).await;
    let page = get(&app, "alpha.test", "/").await;
    assert_eq!(page.text(), "the application's own page");
}

#[laravel::test]
async fn the_applications_own_source_wins() {
    let scratch = Scratch::new();
    let app = app(&scratch, With::OwnSource).await;
    let page = get(&app, "off.test", "/").await;
    assert!(
        page.text().contains("From the application"),
        "{}",
        page.text()
    );
}

/// The server's own static files come after the middleware, so it must step aside for them.
#[laravel::test]
async fn the_applications_public_file_wins_over_a_tenants_logo() {
    let scratch = Scratch::new();
    let app = app(&scratch, With::Nothing).await;
    let logo = "/site/assets/brand/logo.png";
    assert_eq!(get(&app, "alpha.test", logo).await.text(), "alpha-logo");
    let public = scratch.0.join("public/site/assets/brand");
    std::fs::create_dir_all(&public).expect("a folder");
    std::fs::write(public.join("logo.png"), "the application's file").expect("a file");
    assert_ne!(get(&app, "alpha.test", logo).await.text(), "alpha-logo");
}
