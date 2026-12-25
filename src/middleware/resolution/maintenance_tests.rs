//! Maintenance on the tenant request path and on central routes, over HTTP.
//!
//! The tenant routes run the resolution step and then the real [`TenantConnection`], so a request
//! that reached the pool would register a pool in [`POOLS`]. A tenant in maintenance must not.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use laravel::Application;
use laravel::testing::MakesHttpRequests;
use laravel::time::ExactDuration;

use super::*;
use crate::backend::{BackendResult, BoxFuture};
use crate::fake_backend::FakeBackend;
use crate::maintenance::{
    DEFAULT_MAINTENANCE_MESSAGE, MaintenanceScope, MaintenanceState, MaintenanceStore,
    MemoryMaintenanceStore,
};
use crate::middleware::unavailable::UNAVAILABLE_BODY;
use crate::middleware::{CentralMaintenance, ConnectionSettings, TenantConnection};
use crate::pool::{PoolBudget, PoolLimits};
use crate::resolver::{ResolverKind, build};
use crate::secret::Secret;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

static POOLS: LazyLock<PoolBudget> =
    LazyLock::new(|| PoolBudget::new(PoolLimits::new(4, 300, 100).unwrap()));

struct MapLoader(HashMap<String, Tenant>);

impl TenantLoader for MapLoader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, BackendResult<Option<Tenant>>> {
        Box::pin(async move { Ok(self.0.get(id.as_str()).cloned()) })
    }
}

fn tenant(id: &str, status: TenantStatus) -> Tenant {
    Tenant {
        id: TenantId::new(id).expect("valid id"),
        status,
        database: TenantDatabase {
            host: "db.internal".to_owned(),
            name: DatabaseName::new(format!("tenant_{id}")).expect("valid name"),
            username: "u".to_owned(),
            password: Secret::new("p"),
            engine: None,
        },
    }
}

fn scope(id: &str) -> MaintenanceScope {
    MaintenanceScope::Tenant(TenantId::new(id).expect("valid id"))
}

fn state(message: Option<&str>, retry_after: Option<u64>) -> MaintenanceState {
    MaintenanceState::new(message.map(str::to_owned), retry_after, 1).expect("valid")
}

async fn pong() -> &'static str {
    "pong"
}

/// Tenant routes `/<id>/ping` (resolution only) and `/<id>/pool` (resolution, then the pool
/// middleware), plus a central route `/central` behind [`CentralMaintenance`], all on one cache.
fn create(cache: MaintenanceCache) -> Application {
    let loader = MapLoader(
        [
            ("acme", TenantStatus::Active),
            ("globex", TenantStatus::Active),
            ("frozen", TenantStatus::Suspended),
        ]
        .into_iter()
        .map(|(id, status)| (id.to_owned(), tenant(id, status)))
        .collect(),
    );
    let loader = Arc::new(loader);
    Application::configure()
        .with_routing(move |routing, _| {
            let (cache, loader) = (cache.clone(), loader.clone());
            routing.routes(move |route| {
                let resolution = || {
                    InitializeTenancy::new(
                        build(ResolverKind::Path, ""),
                        Arc::new(FakeBackend::default()),
                        loader.clone(),
                        "X-Org",
                    )
                    .with_maintenance(cache.clone())
                };
                let settings = ConnectionSettings {
                    acquire_timeout: ExactDuration::from(Duration::from_secs(1)),
                    idle_timeout: ExactDuration::from(Duration::from_secs(60)),
                };
                for id in ["acme", "globex", "frozen", "ghost"] {
                    route
                        .get(&format!("/{id}/ping"), pong)
                        .middleware(resolution());
                    route
                        .get(&format!("/{id}/pool"), pong)
                        .middleware(resolution())
                        .middleware(TenantConnection::new(POOLS.clone(), settings));
                }
                route
                    .get("/central", pong)
                    .middleware(CentralMaintenance::new(cache.clone()));
            });
        })
        .create()
}

fn setup() -> (Arc<MemoryMaintenanceStore>, MaintenanceCache, Application) {
    let store = Arc::new(MemoryMaintenanceStore::new());
    let cache = MaintenanceCache::new(store.clone(), Duration::from_secs(3600));
    let app = create(cache.clone());
    (store, cache, app)
}

#[laravel::test]
async fn a_tenant_in_maintenance_gets_the_503_and_never_reaches_the_pool() {
    let (store, cache, app) = setup();
    store
        .put(&scope("acme"), &state(Some("Back at noon"), Some(120)))
        .await
        .unwrap();
    cache.invalidate();
    let response = app.get("/acme/pool").await;
    response.assert_status(503);
    response.assert_header("cache-control", "no-store");
    response.assert_header("retry-after", "120");
    response.assert_header("vary", "Host, X-Forwarded-Host, X-Org");
    // The 503 body is the message, so the handler ("pong") never answered.
    assert_eq!(response.text(), "Back at noon");
    let acme = TenantId::new("acme").unwrap();
    assert!(!POOLS.is_open(&acme));
    assert_eq!(POOLS.leases(&acme), 0);

    // Without a message: the fixed default text and the default Retry-After.
    store.put(&scope("acme"), &state(None, None)).await.unwrap();
    cache.invalidate();
    let response = app.get("/acme/ping").await;
    response.assert_status(503);
    response.assert_header("retry-after", "60");
    assert_eq!(response.text(), DEFAULT_MAINTENANCE_MESSAGE);
    // Another tenant is served.
    app.get("/globex/ping").await.assert_status(200);
}

#[laravel::test]
async fn all_tenants_covers_every_tenant_and_off_restores_service() {
    let (store, cache, app) = setup();
    store
        .put(
            &MaintenanceScope::AllTenants,
            &state(Some("Upgrading"), Some(300)),
        )
        .await
        .unwrap();
    cache.invalidate();
    for path in ["/acme/ping", "/globex/ping", "/globex/pool"] {
        let response = app.get(path).await;
        response.assert_status(503);
        response.assert_header("retry-after", "300");
        assert_eq!(response.text(), "Upgrading", "{path}");
    }
    assert!(!POOLS.is_open(&TenantId::new("globex").unwrap()));
    // The central application is not a tenant.
    app.get("/central").await.assert_status(200);

    assert!(store.remove(&MaintenanceScope::AllTenants).await.unwrap());
    cache.invalidate();
    let response = app.get("/acme/ping").await;
    response.assert_status(200);
    assert_eq!(response.text(), "pong");
}

#[laravel::test]
async fn unknown_and_suspended_tenants_keep_the_canonical_404() {
    let (store, cache, app) = setup();
    store
        .put(
            &MaintenanceScope::AllTenants,
            &state(Some("Upgrading"), None),
        )
        .await
        .unwrap();
    store
        .put(&scope("ghost"), &state(None, None))
        .await
        .unwrap();
    cache.invalidate();
    for path in ["/ghost/ping", "/frozen/ping"] {
        let response = app.get(path).await;
        response.assert_status(404);
        assert!(!response.text().contains("Upgrading"), "{path}");
    }
}

#[laravel::test]
async fn an_unreadable_maintenance_table_fails_closed_with_the_lookup_503() {
    let (store, cache, app) = setup();
    store.set_failing(true);
    cache.invalidate();
    for path in ["/acme/ping", "/central"] {
        let response = app.get(path).await;
        response.assert_status(503);
        response.assert_header("cache-control", "no-store");
        assert_eq!(response.text(), UNAVAILABLE_BODY, "{path}");
    }
}

#[laravel::test]
async fn central_maintenance_closes_central_routes_only() {
    let (store, cache, app) = setup();
    app.get("/central").await.assert_status(200);
    store
        .put(
            &MaintenanceScope::Central,
            &state(Some("Landlord down"), Some(90)),
        )
        .await
        .unwrap();
    cache.invalidate();
    let response = app.get("/central").await;
    response.assert_status(503);
    response.assert_header("retry-after", "90");
    assert_eq!(response.text(), "Landlord down");
    app.get("/acme/ping").await.assert_status(200);

    store.remove(&MaintenanceScope::Central).await.unwrap();
    cache.invalidate();
    app.get("/central").await.assert_status(200);
}
