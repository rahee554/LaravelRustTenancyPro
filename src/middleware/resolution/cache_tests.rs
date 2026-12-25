//! The request path's registry cache (security review M5). A warm host costs one central lookup,
//! an unknown host is remembered as unknown and never becomes a tenant on its own, a failure is
//! not cached, a status change is seen after `invalidate_tenant`, and `TENANCY_PRO_ENABLED` and the
//! cache settings change behaviour.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use laravel::Application;
use laravel::testing::MakesHttpRequests;

use super::*;
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::domain::Domain;
use crate::middleware::TenantContext;
use crate::plan::Target;
use crate::resolver::{ResolverKind, build};
use crate::secret::Secret;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

pub(super) const HOST: &str = "acme.example.test";
const UNKNOWN: &str = "nobody.example.test";

/// The central `domains` table. Counts every lookup; `failing` makes each lookup fail.
#[derive(Default)]
pub(super) struct CountingBackend {
    domains: Mutex<HashMap<String, String>>,
    calls: AtomicUsize,
    failing: AtomicBool,
}

impl CountingBackend {
    fn with(host: &str, id: &str) -> Self {
        let backend = Self::default();
        backend.add(host, id);
        backend
    }

    pub(super) fn add(&self, host: &str, id: &str) {
        self.domains
            .lock()
            .unwrap()
            .insert(host.to_owned(), id.to_owned());
    }

    pub(super) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

fn no_names() -> BoxFuture<'static, BackendResult<Vec<String>>> {
    Box::pin(async { Ok(Vec::new()) })
}

impl TenancyBackend for CountingBackend {
    fn tenant_for_domain<'a>(
        &'a self,
        domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.failing.load(Ordering::SeqCst) {
                return Err(BackendError::new("central database unreachable"));
            }
            let owner = self.domains.lock().unwrap().get(domain.as_str()).cloned();
            Ok(owner)
        })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        no_names()
    }

    fn expected_migrations<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        no_names()
    }

    fn recorded_migrations<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        no_names()
    }

    fn pending_seeders<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        no_names()
    }

    fn apply_migrations<'a>(
        &'a self,
        _target: &'a Target,
        _pending: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Err(BackendError::new("read-only test backend")) })
    }
}

/// The central `tenants` table, by id. Counts every load.
#[derive(Default)]
pub(super) struct CountingLoader {
    records: Mutex<HashMap<String, Tenant>>,
    calls: AtomicUsize,
}

impl CountingLoader {
    fn with(record: Tenant) -> Self {
        let loader = Self::default();
        loader.put(record);
        loader
    }

    pub(super) fn put(&self, record: Tenant) {
        self.records
            .lock()
            .unwrap()
            .insert(record.id.as_str().to_owned(), record);
    }

    pub(super) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl TenantLoader for CountingLoader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, BackendResult<Option<Tenant>>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let record = self.records.lock().unwrap().get(id.as_str()).cloned();
            Ok(record)
        })
    }
}

pub(super) fn tenant(id: &str, status: TenantStatus) -> Tenant {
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

pub(super) fn active_acme() -> (CountingBackend, CountingLoader) {
    (
        CountingBackend::with(HOST, "acme"),
        CountingLoader::with(tenant("acme", TenantStatus::Active)),
    )
}

pub(super) fn registry_for(config: &TenancyConfig) -> TenantRegistry {
    TenantRegistry::new(config.registry_config())
}

pub(super) async fn resolve(
    registry: &TenantRegistry,
    backend: &CountingBackend,
    loader: &CountingLoader,
    host: &str,
) -> Result<TenantContext, ResolveRequestError> {
    let parts = RequestParts {
        host: Some(host.to_owned()),
        path: "/".to_owned(),
        headers: Vec::new(),
        peer: None,
        query: None,
    };
    let resolver = build(ResolverKind::Domain, "");
    resolve_cached(registry, resolver.as_ref(), backend, loader, &parts).await
}

#[laravel::test]
async fn a_warm_host_costs_one_central_lookup() {
    let registry = registry_for(&TenancyConfig::default());
    let (backend, loader) = active_acme();
    for spelling in [HOST, "ACME.example.test", "acme.example.test.:8443", HOST] {
        let context = resolve(&registry, &backend, &loader, spelling)
            .await
            .expect("resolves");
        assert_eq!(context.tenant().id.as_str(), "acme", "{spelling}");
    }
    assert_eq!((backend.calls(), loader.calls()), (1, 1));
}

#[laravel::test]
async fn an_unknown_host_flood_reaches_the_central_database_once() {
    let registry = registry_for(&TenancyConfig::default());
    let (backend, loader) = active_acme();
    for _ in 0..100 {
        let err = resolve(&registry, &backend, &loader, UNKNOWN)
            .await
            .unwrap_err();
        assert_eq!(err, ResolveRequestError::Unknown);
    }
    assert_eq!((backend.calls(), loader.calls()), (1, 0));
}

#[laravel::test]
async fn the_negative_ttl_bounds_how_long_an_unknown_host_is_remembered() {
    // The lookups take microseconds, far inside the 300 ms TTL; the 700 ms sleep is far beyond it.
    let config = TenancyConfig {
        negative_cache_ttl: Duration::from_millis(300).into(),
        ..TenancyConfig::default()
    };
    let registry = registry_for(&config);
    let (backend, loader) = active_acme();
    for round in 1..=2 {
        if round == 2 {
            std::thread::sleep(Duration::from_millis(700));
        }
        for _ in 0..20 {
            let err = resolve(&registry, &backend, &loader, UNKNOWN)
                .await
                .unwrap_err();
            assert_eq!(err, ResolveRequestError::Unknown);
        }
        assert_eq!(
            backend.calls(),
            round,
            "one central lookup per negative TTL"
        );
    }
}

#[laravel::test]
async fn zero_ttls_turn_each_cache_off() {
    let no_negative = TenancyConfig {
        negative_cache_ttl: Duration::ZERO.into(),
        ..TenancyConfig::default()
    };
    let registry = registry_for(&no_negative);
    let (backend, loader) = active_acme();
    for _ in 0..5 {
        let err = resolve(&registry, &backend, &loader, UNKNOWN)
            .await
            .unwrap_err();
        assert_eq!(err, ResolveRequestError::Unknown);
    }
    assert_eq!(backend.calls(), 5, "TENANCY_PRO_NEGATIVE_CACHE_TTL=0");

    let no_positive = TenancyConfig {
        cache_ttl: Duration::ZERO.into(),
        ..TenancyConfig::default()
    };
    let registry = registry_for(&no_positive);
    let (backend, loader) = active_acme();
    for _ in 0..3 {
        assert!(resolve(&registry, &backend, &loader, HOST).await.is_ok());
    }
    assert_eq!(loader.calls(), 3, "TENANCY_PRO_CACHE_TTL=0");
}

#[laravel::test]
async fn a_remembered_unknown_host_stays_unknown_until_forgotten() {
    let registry = registry_for(&TenancyConfig::default());
    let backend = CountingBackend::default();
    let loader = CountingLoader::with(tenant("acme", TenantStatus::Active));
    let first = resolve(&registry, &backend, &loader, HOST).await;
    assert_eq!(first.unwrap_err(), ResolveRequestError::Unknown);

    // The host is added to the central table. The negative entry still answers "unknown": it
    // never turns into a tenant, and it costs no lookup.
    backend.add(HOST, "acme");
    let cached = resolve(&registry, &backend, &loader, HOST).await;
    assert_eq!(cached.unwrap_err(), ResolveRequestError::Unknown);
    assert_eq!((backend.calls(), loader.calls()), (1, 0));

    registry.forget_host(HOST).await;
    let found = resolve(&registry, &backend, &loader, HOST)
        .await
        .expect("resolves after forget_host");
    assert_eq!(found.tenant().id.as_str(), "acme");
    assert_eq!(backend.calls(), 2);
}

#[laravel::test]
async fn a_status_change_is_seen_after_invalidate_tenant() {
    let registry = registry_for(&TenancyConfig::default());
    let (backend, loader) = active_acme();
    assert!(resolve(&registry, &backend, &loader, HOST).await.is_ok());

    loader.put(tenant("acme", TenantStatus::Suspended));
    assert!(
        resolve(&registry, &backend, &loader, HOST).await.is_ok(),
        "cached until invalidated or the TTL ends"
    );
    assert_eq!(loader.calls(), 1);

    registry.invalidate_tenant(&TenantId::new("acme").expect("valid id"));
    for _ in 0..2 {
        let err = resolve(&registry, &backend, &loader, HOST)
            .await
            .unwrap_err();
        assert_eq!(err, ResolveRequestError::NotServable);
    }
    assert!(loader.calls() >= 2, "reloaded after the invalidation");
}

#[laravel::test]
async fn a_failed_lookup_is_not_cached() {
    let registry = registry_for(&TenancyConfig::default());
    let (backend, loader) = active_acme();
    backend.failing.store(true, Ordering::SeqCst);
    let err = resolve(&registry, &backend, &loader, HOST)
        .await
        .unwrap_err();
    assert_eq!(err, ResolveRequestError::Lookup);

    backend.failing.store(false, Ordering::SeqCst);
    let context = resolve(&registry, &backend, &loader, HOST)
        .await
        .expect("resolves once the database is back");
    assert_eq!(context.tenant().id.as_str(), "acme");
    assert_eq!(backend.calls(), 2);
}

#[laravel::test]
async fn a_foreign_record_is_never_cached_as_the_host_tenant() {
    let registry = registry_for(&TenancyConfig::default());
    let backend = CountingBackend::with(HOST, "acme");
    // The loader answers a lookup for "acme" with globex's record.
    let lying = CountingLoader::default();
    lying
        .records
        .lock()
        .unwrap()
        .insert("acme".to_owned(), tenant("globex", TenantStatus::Active));
    for _ in 0..2 {
        let err = resolve(&registry, &backend, &lying, HOST)
            .await
            .unwrap_err();
        assert_eq!(err, ResolveRequestError::Unknown);
    }
}

async fn pong() -> &'static str {
    "pong"
}

/// `/acme/on` runs behind tenancy that is on, `/acme/off` behind `TENANCY_PRO_ENABLED=false`.
fn on_and_off() -> Application {
    Application::configure()
        .with_routing(|routing, _| {
            routing.routes(|route| {
                let middleware = |enabled: bool| {
                    let config = TenancyConfig {
                        enabled,
                        ..TenancyConfig::default()
                    };
                    InitializeTenancy::from_config(
                        build(ResolverKind::Path, ""),
                        Arc::new(CountingBackend::default()),
                        Arc::new(CountingLoader::with(tenant("acme", TenantStatus::Active))),
                        "X-Org",
                        &config,
                    )
                };
                route.get("/acme/on", pong).middleware(middleware(true));
                route.get("/acme/off", pong).middleware(middleware(false));
            });
        })
        .create()
}

#[laravel::test(app = on_and_off)]
async fn tenancy_disabled_refuses_every_tenant_route(app: Application) {
    let on = app.get("/acme/on").await;
    on.assert_status(200);

    let off = app.get("/acme/off").await;
    off.assert_status(404);
    off.assert_header("vary", "Host, X-Forwarded-Host, X-Org");
    off.assert_header("cache-control", "no-store");
}
