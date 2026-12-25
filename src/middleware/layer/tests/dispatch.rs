//! Dispatch from a request: `TenantConnection` writes the tenant marker, the job restores it.

use std::collections::HashMap;
use std::sync::Mutex;

use laravel::queue::{IntoMiddleware, Queueable, job};

use super::*;
use crate::backend::{BackendError, BoxFuture};
use crate::queue::{TenantJob, TenantJobRuntime, TenantLoader};
use crate::tenant::Tenant;

/// Its own budget: a pool stays open in a shared budget, but its connection is registered in one
/// application's manager only, so sharing `POOLS` would leave the other tests' apps without it.
static JOB_POOLS: LazyLock<PoolBudget> =
    LazyLock::new(|| PoolBudget::new(PoolLimits::new(3, 300, 100).unwrap()));

/// The default connection each job body saw.
static RAN: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[derive(Queueable)]
struct Probe {
    n: u32,
}

#[job]
impl Probe {
    fn middleware(&self) -> impl IntoMiddleware {
        TenantJob
    }

    async fn handle(self) -> laravel::Result<()> {
        RAN.lock()
            .unwrap()
            .push(db::manager().default_connection_name());
        let _ = self.n;
        Ok(())
    }
}

struct Loader(HashMap<String, Tenant>);

impl TenantLoader for Loader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move { Ok(self.0.get(id.as_str()).cloned()) })
    }
}

/// Dispatches a tenant job from inside the request and answers with the outcome.
async fn dispatch() -> String {
    match laravel::queue::dispatch_sync(Probe { n: 1 }).await {
        Ok(()) => "ok".to_owned(),
        Err(err) => err.to_string(),
    }
}

fn create_dispatching() -> Application {
    let tenants = ["acme", "globex"]
        .map(|id| (id.to_owned(), tenant(id)))
        .into_iter()
        .collect();
    let middleware = TenantConnection::new(JOB_POOLS.clone(), settings());
    // The documented wiring: the worker opens the HTTP layer's engine.
    let runtime = TenantJobRuntime::new(Arc::new(Loader(tenants)), JOB_POOLS.clone(), settings())
        .with_engine(middleware.engine().clone());
    Application::configure()
        .with_services(move |app| {
            app.instance(runtime);
        })
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                route
                    .get("/dispatch", dispatch)
                    .middleware(FakeResolver)
                    .middleware(middleware);
                // A request that never went through `TenantConnection`: nothing writes the marker.
                route.get("/unmarked", dispatch).middleware(FakeResolver);
            });
        })
        .create()
}

// Holding the std lock across awaits is the point: it keeps the whole test serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create_dispatching)]
async fn a_job_dispatched_from_a_tenant_request_runs_for_that_tenant(app: Application) {
    let _serial = crate::middleware::test_support::serial();
    RAN.lock().unwrap().clear();
    for id in ["acme", "globex"] {
        let response = app.get("/dispatch").header("x-test-tenant", id).await;
        response.assert_status(200);
        assert_eq!(response.text(), "ok");
    }
    assert_eq!(*RAN.lock().unwrap(), ["tenant:acme", "tenant:globex"]);
    assert_eq!(JOB_POOLS.stats().leases, 0, "every lease released");

    // Without `TenantConnection` no marker is written, so the job fails closed and never runs.
    RAN.lock().unwrap().clear();
    let response = app.get("/unmarked").header("x-test-tenant", "acme").await;
    response.assert_status(200);
    assert!(response.text().contains("no tenant"), "{}", response.text());
    assert!(
        RAN.lock().unwrap().is_empty(),
        "the unmarked job did not run"
    );
}
