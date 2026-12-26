//! A server that did not do the move itself: it learns of it from the maintenance snapshot.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use super::cache_tests::{CountingBackend, CountingLoader, tenant};
use super::*;
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::maintenance::{
    MaintenanceScope, MaintenanceSnapshot, MaintenanceState, MaintenanceStore,
};
use crate::middleware::TenantContext;
use crate::pool::ReadTime;
use crate::resolver::{ResolverKind, build};
use crate::tenant::{DatabaseName, Tenant, TenantStatus};

#[derive(Default)]
struct Journal(Mutex<Option<String>>);

impl MaintenanceStore for Journal {
    fn load(&self) -> BoxFuture<'_, BackendResult<MaintenanceSnapshot>> {
        Box::pin(async move {
            let moved = self.0.lock().unwrap().clone();
            Ok(MaintenanceSnapshot::default().with_moved(
                moved
                    .map(|text| ("acme".to_owned(), text))
                    .into_iter()
                    .collect::<BTreeMap<_, _>>(),
            ))
        })
    }
    fn put<'a>(
        &'a self,
        _: &'a MaintenanceScope,
        _: &'a MaintenanceState,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
    fn remove<'a>(&'a self, _: &'a MaintenanceScope) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
}

fn on(database: &str) -> Tenant {
    let mut record = tenant("acme", TenantStatus::Active);
    record.database.name = DatabaseName::new(database).unwrap();
    record
}

struct Server {
    journal: Arc<Journal>,
    cache: MaintenanceCache,
    registry: TenantRegistry,
    moved: super::moved::Moved,
    backend: CountingBackend,
    loader: CountingLoader,
}

impl Server {
    fn new() -> Self {
        let journal = Arc::new(Journal::default());
        Self {
            cache: MaintenanceCache::new(journal.clone(), Duration::from_secs(3600)),
            journal,
            registry: TenantRegistry::default(),
            moved: super::moved::Moved::default(),
            backend: CountingBackend::default(),
            loader: CountingLoader::default(),
        }
    }

    async fn resolve(&self) -> TenantContext {
        let parts = RequestParts {
            host: Some("acme.test".to_owned()),
            path: "/".to_owned(),
            ..RequestParts::default()
        };
        let resolver = build(ResolverKind::Domain, "");
        resolve_cached(
            &self.registry,
            resolver.as_ref(),
            &self.backend,
            &self.loader,
            &parts,
        )
        .await
        .unwrap()
    }

    /// What `InitializeTenancy::handle` does.
    async fn request(&self) -> String {
        let mut context = self.resolve().await;
        if self.outdated(&context).await {
            context = self.resolve().await;
        }
        context.tenant().database.name.as_str().to_owned()
    }

    async fn outdated(&self, context: &TenantContext) -> bool {
        self.moved
            .outdated(Some(&self.cache), &self.registry, context)
            .await
    }

    fn switch(&self, database: &str, text: &str) {
        self.loader.put(on(database));
        *self.journal.0.lock().unwrap() = Some(text.to_owned());
        self.cache.invalidate();
    }
}

#[laravel::test]
async fn every_move_drops_the_cached_record_once() {
    let server = Server::new();
    server.backend.add("acme.test", "acme");
    server.loader.put(on("tenant_old"));
    assert_eq!(server.request().await, "tenant_old");
    server.loader.put(on("tenant_new"));
    assert_eq!(
        server.request().await,
        "tenant_old",
        "cached: the test would prove nothing"
    );

    server.switch("tenant_new", "m1:1:false");
    assert_eq!(server.request().await, "tenant_new");
    server.loader.put(on("tenant_other"));
    assert_eq!(
        server.request().await,
        "tenant_new",
        "a known move leaves the cache alone"
    );

    server.switch("tenant_old", "m1:2:true");
    assert_eq!(
        server.request().await,
        "tenant_old",
        "the way back is a move too"
    );
}

/// Two requests hold the old record when the first of them sees the move.
#[laravel::test]
async fn a_request_that_was_already_under_way_reads_again_too() {
    let server = Server::new();
    server.backend.add("acme.test", "acme");
    server.loader.put(on("tenant_old"));
    let (first, second) = (server.resolve().await, server.resolve().await);
    server.switch("tenant_new", "m1:1:false");
    assert!(server.outdated(&first).await);
    assert!(server.outdated(&second).await);
    let fresh = TenantContext::new(Arc::new(on("tenant_new"))).read_at(ReadTime::now());
    assert!(!server.outdated(&fresh).await);
}
