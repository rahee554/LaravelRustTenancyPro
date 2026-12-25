use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use laravel::Application;
use laravel::context::add_hidden;
use laravel::queue::{IntoMiddleware, Queueable, job};
use laravel::time::ExactDuration;

use super::*;
use crate::backend::{BackendError, BoxFuture};
use crate::middleware::{ConnectionSettings, TenantContext, TenantEngine, test_support::serial};
use crate::pool::tests::{RecordingSink, tenant};
use crate::pool::{PoolBudget, PoolLimits};
use crate::queue::JobPolicy;
use crate::tenant::{Tenant, TenantId, TenantStatus};

/// The default connection each job body saw, in run order.
static RAN: Mutex<Vec<String>> = Mutex::new(Vec::new());

static POOLS: LazyLock<PoolBudget> =
    LazyLock::new(|| PoolBudget::new(PoolLimits::new(4, 300, 100).unwrap()));
/// One pool only, so a held lease makes every other tenant's job find the budget full.
static TINY: LazyLock<PoolBudget> =
    LazyLock::new(|| PoolBudget::new(PoolLimits::new(1, 1, 1).unwrap()));

fn ran() -> Vec<String> {
    RAN.lock().unwrap().clone()
}

/// A job that declares the middleware and records the connection it runs on.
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
            .push(laravel::db::manager().default_connection_name());
        let _ = self.n;
        Ok(())
    }
}

/// The same job, but pushed to tenant `b`'s queue.
#[derive(Queueable)]
struct OnTenantB {
    n: u32,
}

#[job(queue = "tenant-b")]
impl OnTenantB {
    fn middleware(&self) -> impl IntoMiddleware {
        TenantJob
    }

    async fn handle(self) -> laravel::Result<()> {
        RAN.lock().unwrap().push("on-b".to_owned());
        let _ = self.n;
        Ok(())
    }
}

struct Fixture(HashMap<String, Tenant>);

impl TenantLoader for Fixture {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move { Ok(self.0.get(id.as_str()).cloned()) })
    }
}

fn runtime(pools: PoolBudget, policy: JobPolicy) -> TenantJobRuntime {
    let mut suspended = tenant("sus");
    suspended.status = TenantStatus::Suspended;
    let tenants = [tenant("a"), tenant("b"), suspended]
        .into_iter()
        .map(|t| (t.id.as_str().to_owned(), t))
        .collect();
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    };
    TenantJobRuntime::new(Arc::new(Fixture(tenants)), pools, settings)
        .with_policy(policy)
        .with_engine(TenantEngine::MySql)
}

fn app_with(runtime: Option<TenantJobRuntime>) -> Application {
    let builder = Application::configure();
    match runtime {
        Some(runtime) => builder.with_services(move |app| {
            app.instance(runtime);
        }),
        None => builder,
    }
    .create()
}

fn create() -> Application {
    app_with(Some(runtime(POOLS.clone(), JobPolicy::default())))
}

fn create_discarding() -> Application {
    let discard = JobPolicy {
        unknown_tenant: RefusalAction::Discard,
        unservable_tenant: RefusalAction::Discard,
    };
    app_with(Some(runtime(POOLS.clone(), discard)))
}

fn create_bare() -> Application {
    app_with(None)
}

fn create_tiny() -> Application {
    app_with(Some(runtime(TINY.clone(), JobPolicy::default())))
}

/// Dispatches `job` inline from a context that carries `marker`, as a request would have left it.
async fn run<J: laravel::queue::Job>(
    app: &Application,
    marker: Option<&str>,
    job: J,
) -> Result<(), String> {
    let marker = marker.map(str::to_owned);
    app.scope(async move || {
        if let Some(marker) = marker {
            add_hidden(TENANT_MARKER, marker);
        }
        laravel::queue::dispatch_sync(job)
            .await
            .map_err(|e| e.to_string())
    })
    .await
}

// Holding the std lock across awaits is the point: it keeps the whole test serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn job_runs_on_the_connection_of_its_marker_tenant(app: Application) {
    let _serial = serial();
    RAN.lock().unwrap().clear();
    let central = laravel::db::manager().default_connection_name();
    for id in ["a", "b"] {
        run(&app, Some(id), Probe { n: 1 }).await.unwrap();
    }
    assert_eq!(ran(), ["tenant:a", "tenant:b"]);
    for id in ["a", "b"] {
        assert_eq!(
            POOLS.leases(&TenantId::new(id).unwrap()),
            0,
            "lease released"
        );
    }
    assert_eq!(laravel::db::manager().default_connection_name(), central);
}

/// Starts from a `TenantContext`, not a hand-written marker: `stamp_dispatch` writes the marker,
/// the real `dispatch_sync` copies it into the payload, and the worker restores it and runs the
/// job on that tenant's connection. The job also records the restored hidden marker itself.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn dispatch_from_a_tenant_context_carries_the_tenant_id_to_the_job(app: Application) {
    let _serial = serial();
    RAN.lock().unwrap().clear();
    for id in ["a", "b"] {
        let ctx = TenantContext::new(Arc::new(tenant(id)));
        app.scope(async move || {
            assert_eq!(get_hidden::<String>(TENANT_MARKER), None, "starts unmarked");
            crate::queue::stamp_dispatch(&ctx);
            assert_eq!(get_hidden::<String>(TENANT_MARKER).as_deref(), Some(id));
            laravel::queue::dispatch_sync(Probe { n: 1 }).await.unwrap();
        })
        .await;
    }
    assert_eq!(ran(), ["tenant:a", "tenant:b"]);
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn missing_invalid_unknown_or_suspended_tenant_fails_the_job_unrun(app: Application) {
    let _serial = serial();
    RAN.lock().unwrap().clear();
    let cases = [
        (None, "no tenant"),
        (Some(""), "no tenant"),
        (Some("A/../b"), "invalid"),
        (Some("ghost"), "unknown tenant"),
        (Some("sus"), "not active"),
    ];
    for (marker, reason) in cases {
        let err = run(&app, marker, Probe { n: 1 }).await.unwrap_err();
        assert!(err.contains(reason), "{marker:?}: {err}");
    }
    assert!(ran().is_empty(), "no refused job ran");
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create_discarding)]
async fn policy_can_discard_unknown_and_suspended_tenants(app: Application) {
    let _serial = serial();
    RAN.lock().unwrap().clear();
    for id in ["ghost", "sus"] {
        run(&app, Some(id), Probe { n: 1 }).await.unwrap();
    }
    // A missing marker still fails: the policy covers only a tenant that is named.
    run(&app, None, Probe { n: 1 }).await.unwrap_err();
    assert!(ran().is_empty());
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_tenant_queue_must_match_the_marker(app: Application) {
    let _serial = serial();
    RAN.lock().unwrap().clear();
    let err = run(&app, Some("a"), OnTenantB { n: 1 }).await.unwrap_err();
    assert!(err.contains("another tenant"), "{err}");
    assert!(ran().is_empty());
    run(&app, Some("b"), OnTenantB { n: 1 }).await.unwrap();
    assert_eq!(ran(), ["on-b"]);
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create_bare)]
async fn an_unregistered_runtime_fails_the_job_closed(app: Application) {
    let _serial = serial();
    RAN.lock().unwrap().clear();
    let err = run(&app, Some("a"), Probe { n: 1 }).await.unwrap_err();
    assert!(err.contains("not registered"), "{err}");
    assert!(ran().is_empty());
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create_tiny)]
async fn a_full_pool_budget_fails_a_sync_job_instead_of_dropping_it(app: Application) {
    let _serial = serial();
    RAN.lock().unwrap().clear();
    let held = TINY
        .acquire(&tenant("a"), &RecordingSink::default())
        .unwrap();
    let err = run(&app, Some("b"), Probe { n: 1 }).await.unwrap_err();
    assert!(err.contains("busy"), "{err}");
    assert!(ran().is_empty());
    drop(held);
    run(&app, Some("b"), Probe { n: 1 }).await.unwrap();
    assert_eq!(ran(), ["tenant:b"]);
}
