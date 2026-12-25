//! The application of `application.rs` with three tenants on SQLite files, and how a test starts and
//! ends maintenance. Every handler counts its runs.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use laravel::Application;
use laravel::container::Registrar;
use laravel::db::{self, Values};
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests, TestResponse};
use laravel_rust_tenancy_pro::maintenance::{MaintenanceState, SqlMaintenanceStore};
use laravel_rust_tenancy_pro::{MaintenanceCache, MaintenanceScope, MaintenanceStore, TenantId};

pub use super::application::Step;
use super::application::application;

/// The operator's message, which is text and not markup.
pub const MESSAGE: &str = "New disks <b>tonight</b> & \"tomorrow\"";
/// The address requests come from, which the header and query resolvers trust.
pub const PROXY: &str = "10.0.0.9:4000";
/// Names that address: a test request has no socket.
pub const PEER_HEADER: &str = "x-test-peer";

pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let (process, n) = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(format!("tp_maintenance_front_{process}_{n}"));
        let _ = std::fs::remove_dir_all(&path);
        let brand = path.join("tenants/acme/files/brand");
        std::fs::create_dir_all(&brand).expect("folders");
        std::fs::write(brand.join("logo.png"), b"the logo").expect("a logo");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What a test changes in the application.
pub type Services = Box<dyn FnOnce(&mut Registrar)>;

pub struct World {
    pub app: Application,
    pub hits: Arc<AtomicU32>,
    pub scratch: Scratch,
}

pub async fn world(step: Step) -> World {
    build(step, false, Box::new(|_| {})).await
}

pub async fn build(step: Step, own_route: bool, services: Services) -> World {
    let scratch = Scratch::new();
    let hits = Arc::new(AtomicU32::new(0));
    let app = application(&scratch, step, own_route, services, &hits);
    app.boot().await.expect("boots");
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.scope(async || {
        let conn = db::connection("central").expect("central");
        for (id, status) in [
            ("acme", "active"),
            ("bolt", "active"),
            ("frozen", "suspended"),
        ] {
            let data = serde_json::json!({ "homepage": { "revision": 1, "page": {
                "title": format!("{id} & sons"), "primary": "#0a6b36", "background": "#fff6e0",
                "logo": "brand/logo.png", "sections": [] } } });
            let row = Values::new()
                .set("id", id)
                .set("database", id)
                .set("database_mode", "dedicated")
                .set("status", status)
                .set("has_homepage", true)
                .set("data", data.to_string());
            conn.table("tenants").insert(row).await.expect("a tenant");
            let row = Values::new()
                .set("domain", format!("{id}.test"))
                .set("tenant_id", id);
            conn.table("domains").insert(row).await.expect("a domain");
        }
    })
    .await;
    World { app, hits, scratch }
}

pub fn tenant(id: &str) -> MaintenanceScope {
    MaintenanceScope::Tenant(TenantId::new(id).expect("an id"))
}

impl World {
    /// Starts maintenance the way another process does: only the table changes, and the cache of
    /// this one is new.
    pub async fn start(&self, scope: MaintenanceScope) {
        self.write(scope).await;
        self.forget().await;
    }

    /// Only the table.
    pub async fn write(&self, scope: MaintenanceScope) {
        self.app
            .scope(async || {
                let state = MaintenanceState::new(Some(MESSAGE.to_owned()), Some(120), 1);
                SqlMaintenanceStore::new("central")
                    .put(&scope, &state.expect("valid"))
                    .await
                    .expect("saved");
            })
            .await;
    }

    pub async fn end(&self, scope: MaintenanceScope) {
        self.app
            .scope(async || {
                let store = SqlMaintenanceStore::new("central");
                store.remove(&scope).await.expect("removed");
            })
            .await;
        self.forget().await;
    }

    pub async fn forget(&self) {
        self.app
            .scope(async || {
                if let Ok(cache) = laravel::resolve::<MaintenanceCache>().await {
                    cache.invalidate();
                }
            })
            .await;
    }

    pub async fn get(&self, url: &str) -> TestResponse {
        self.app
            .get(format!("https://{url}").as_str())
            .header("accept", "text/html,application/xhtml+xml,*/*;q=0.8")
            .await
    }

    pub fn hits(&self) -> u32 {
        self.hits.load(Ordering::SeqCst)
    }
}

/// The answer leads to `to` and may not be kept.
#[track_caller]
pub fn leads_to(response: &TestResponse, status: u16, to: &str, what: &str) {
    assert_eq!(
        response.status().as_u16(),
        status,
        "{what}: {}",
        response.text()
    );
    let header = |name: &str| {
        let value = response.headers().get(name);
        value.and_then(|v| v.to_str().ok()).map(str::to_owned)
    };
    assert_eq!(header("location").as_deref(), Some(to), "{what}");
    assert_eq!(
        header("cache-control").as_deref(),
        Some("no-store"),
        "{what}"
    );
    assert_eq!(header("set-cookie"), None, "{what}: no session");
}
