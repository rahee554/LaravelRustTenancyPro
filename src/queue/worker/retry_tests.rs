//! Retries of tenant jobs through the framework's real worker (`queue:work`) on an in-memory
//! queue driver, so the framework's own `tries` accounting decides (readiness audit, queue gaps).
//!
//! The driver counts each reservation as an attempt, as the built-in drivers do
//! (`laravel-rust-queue-0.4.0/src/queue/driver.rs:197-201`), makes a released job available at
//! once (it records the delay instead of waiting it out) and records how each job ended.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use laravel::Application;
use laravel::config::queue::{ConnectionConfig, FailedJobs};
use laravel::context::add_hidden;
use laravel::queue::{IntoMiddleware, Queueable, job};
use laravel::testing::MakesConsoleRequests;
use laravel::time::ExactDuration;

use super::*;
use crate::backend::{BackendError, BoxFuture};
use crate::memory_queue::{Memory, QUEUE, only_job};
use crate::middleware::{ConnectionSettings, TenantEngine, test_support::serial};
use crate::pool::tests::tenant;
use crate::pool::{ConnectionSink, PoolBudget, PoolLease, PoolLimits};
use crate::tenant::{Tenant, TenantId};

/// The default connection each job body saw.
static RAN: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// One pool only: a held lease for another tenant makes the budget full.
static TINY: LazyLock<PoolBudget> =
    LazyLock::new(|| PoolBudget::new(PoolLimits::new(1, 1, 1).unwrap()));
/// While set, the loader fails, as during a central database outage.
static CENTRAL_DOWN: AtomicBool = AtomicBool::new(false);

/// Takes the budget's only pool for tenant `rt-a`, so every other tenant finds the budget full.
/// The sink ignores registrations: the budget is shared by the tests, so this acquire may evict
/// the idle pool an earlier test's job registered with that test's own database manager.
fn hold_the_only_pool() -> PoolLease {
    struct Ignore;
    impl ConnectionSink for Ignore {
        fn register(&self, _name: &str, _tenant: &Tenant, _max_connections: u32) {}
        fn unregister(&self, _name: &str) {}
    }
    TINY.acquire(&tenant("rt-a"), &Ignore).unwrap()
}

/// Two tries: one release may happen before it runs.
#[derive(Queueable)]
struct TwoTries {
    n: u32,
}

#[job(tries = 2)]
impl TwoTries {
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

/// The framework default of one try.
#[derive(Queueable)]
struct OneTry {
    n: u32,
}

#[job]
impl OneTry {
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

struct Loader(HashMap<String, Tenant>);

impl TenantLoader for Loader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move {
            if CENTRAL_DOWN.load(Ordering::SeqCst) {
                return Err(BackendError::new("central database unreachable"));
            }
            Ok(self.0.get(id.as_str()).cloned())
        })
    }
}

fn create() -> Application {
    let tenants = ["rt-a", "rt-b"]
        .into_iter()
        .map(|id| (id.to_owned(), tenant(id)))
        .collect();
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    };
    let runtime = TenantJobRuntime::new(Arc::new(Loader(tenants)), TINY.clone(), settings)
        .with_engine(TenantEngine::MySql);
    Application::configure()
        .with_config(|config, _| {
            config
                .queue
                .add_connection("memory", ConnectionConfig::custom("memory"));
            config.queue.failed = FailedJobs::Discard;
        })
        .with_services(move |app| {
            app.queue()
                .extend("memory", |_, _| async { Ok::<_, laravel::Error>(Memory) });
            app.instance(runtime);
        })
        .create()
}

/// Clears the queue and the record, and dispatches `job` for tenant `id` to the memory queue.
async fn dispatch<J: laravel::queue::Job>(app: &Application, id: &str, job: J) {
    QUEUE.lock().unwrap().clear();
    RAN.lock().unwrap().clear();
    let id = id.to_owned();
    app.scope(async move || {
        add_hidden(TENANT_MARKER, id);
        laravel::queue::dispatch(job)
            .on_connection("memory")
            .await
            .unwrap();
    })
    .await;
}

/// One worker run that takes one job, as `queue:work` would in production.
async fn work_one(app: &Application) {
    app.command("queue:work memory --max-jobs 1 --stop-when-empty")
        .await
        .assert_successful();
}

fn ran() -> Vec<String> {
    RAN.lock().unwrap().clone()
}

/// A release delay of the first attempt: 2.5 to 5 seconds.
fn first_release(delay: Duration) -> bool {
    (Duration::from_millis(2500)..=Duration::from_secs(5)).contains(&delay)
}

// Holding the std lock across awaits is the point: it keeps the whole test serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_busy_job_is_released_and_runs_on_its_second_attempt(app: Application) {
    let _serial = serial();
    let held = hold_the_only_pool();
    dispatch(&app, "rt-b", TwoTries { n: 1 }).await;

    work_one(&app).await;
    let (attempts, released, ended) = only_job();
    assert_eq!((attempts, ended), (1, None), "released, not failed");
    assert!(
        released.len() == 1 && first_release(released[0]),
        "{released:?}"
    );
    assert!(ran().is_empty(), "never ran without a lease");

    drop(held);
    work_one(&app).await;
    assert_eq!(only_job().2.as_deref(), Some("deleted"), "succeeded");
    assert_eq!(only_job().0, 2);
    assert_eq!(ran(), ["tenant:rt-b"]);
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_budget_freed_during_the_wait_costs_no_try(app: Application) {
    let _serial = serial();
    let held = hold_the_only_pool();
    dispatch(&app, "rt-b", OneTry { n: 1 }).await;
    let freer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(held);
    });

    work_one(&app).await;
    freer.join().unwrap();
    assert_eq!(only_job(), (1, Vec::new(), Some("deleted".to_owned())));
    assert_eq!(ran(), ["tenant:rt-b"], "ran on its first and only try");
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_job_still_fails_once_its_tries_are_used(app: Application) {
    let _serial = serial();
    let held = hold_the_only_pool();
    dispatch(&app, "rt-b", OneTry { n: 1 }).await;

    work_one(&app).await;
    assert_eq!(only_job().2, None, "the busy attempt is released");
    drop(held);
    // The budget is free now, but the release used the only try: the worker fails the job
    // before it runs (`worker.rs:446`).
    work_one(&app).await;
    let (attempts, _, ended) = only_job();
    assert_eq!(attempts, 2);
    let ended = ended.unwrap();
    assert!(
        ended.starts_with("failed") && ended.contains("tries"),
        "{ended}"
    );
    assert!(ran().is_empty());
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_failed_lookup_releases_the_job_instead_of_failing_it(app: Application) {
    let _serial = serial();
    dispatch(&app, "rt-b", TwoTries { n: 1 }).await;
    CENTRAL_DOWN.store(true, Ordering::SeqCst);
    work_one(&app).await;
    CENTRAL_DOWN.store(false, Ordering::SeqCst);
    let (attempts, released, ended) = only_job();
    assert_eq!((attempts, ended), (1, None), "released, not failed");
    assert!(
        released.len() == 1 && first_release(released[0]),
        "{released:?}"
    );
    assert!(ran().is_empty(), "never ran without its tenant");

    work_one(&app).await;
    assert_eq!(only_job().2.as_deref(), Some("deleted"));
    assert_eq!(ran(), ["tenant:rt-b"]);
}

/// `sync` drops released jobs, so there a failed lookup fails the job at once.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_failed_lookup_fails_a_sync_job(app: Application) {
    let _serial = serial();
    RAN.lock().unwrap().clear();
    CENTRAL_DOWN.store(true, Ordering::SeqCst);
    let result = app
        .scope(async || {
            add_hidden(TENANT_MARKER, "rt-b".to_owned());
            laravel::queue::dispatch_sync(OneTry { n: 1 }).await
        })
        .await;
    CENTRAL_DOWN.store(false, Ordering::SeqCst);
    let err = result.unwrap_err().to_string();
    assert!(err.contains("lookup of tenant `rt-b` failed"), "{err}");
    assert!(
        !err.contains("unreachable"),
        "loader error text not shown: {err}"
    );
    assert!(ran().is_empty());
}
