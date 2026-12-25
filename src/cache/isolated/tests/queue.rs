//! A unique job through the framework's real worker, which takes and releases the lock in two
//! different places, and the keys the worker keeps for itself.

use laravel::cache;
use laravel::config::queue::{ConnectionConfig, FailedJobs};
use laravel::queue::{Queueable, job};
use laravel::testing::MakesConsoleRequests;
use laravel::time::ToSpan as _;

use super::*;
use crate::memory_queue::{Memory as MemoryQueue, QUEUE};
use crate::middleware::test_support::serial;

#[derive(Queueable)]
struct Report {
    day: u32,
}

#[job(unique_for = 1.hours())]
impl Report {
    fn unique_id(&self) -> String {
        self.day.to_string()
    }

    async fn handle(self) -> laravel::Result<()> {
        cache::increment_or_add("reports", 1, 1.hours()).await?;
        Ok(())
    }
}

fn worker(allowed: bool) -> Application {
    builder("memory", |config| {
        config
            .queue
            .add_connection("memory", ConnectionConfig::custom("memory"));
        config.queue.default = "memory".into();
        config.queue.failed = FailedJobs::Discard;
    })
    .with_env(setup::WORKER_KEYS, allowed.to_string())
    .with_services(|app| {
        app.queue().extend("memory", |_, _| async {
            Ok::<_, laravel::Error>(MemoryQueue)
        });
    })
    .create()
}

async fn dispatch(app: &Application, tenant: &'static str) -> usize {
    app.scope(async move || {
        at(Some(tenant), async {
            laravel::queue::dispatch(Report { day: 1 }).await
        })
        .await
        .unwrap();
    })
    .await;
    QUEUE.lock().unwrap().len()
}

// Holding the std lock across awaits is the point: it keeps the whole test serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn a_unique_job_is_unique_in_its_tenant_and_its_lock_is_released_by_the_worker() {
    let _serial = serial();
    QUEUE.lock().unwrap().clear();
    let app = worker(true);
    assert_eq!(dispatch(&app, "a").await, 1);
    assert_eq!(dispatch(&app, "a").await, 1, "one report a day");
    assert_eq!(dispatch(&app, "b").await, 2, "the other tenant has its own");

    app.command("queue:work memory --stop-when-empty")
        .await
        .assert_successful();
    app.scope(async || {
        for tenant in ["a", "b"] {
            let ran = at(Some(tenant), cache::get::<i64>("reports")).await;
            assert_eq!(ran.unwrap(), Some(1), "{tenant}");
        }
    })
    .await;
    assert_eq!(dispatch(&app, "a").await, 3, "the worker released the lock");
    QUEUE.lock().unwrap().clear();
}

#[laravel::test]
async fn the_workers_own_keys_are_central_only_when_allowed() {
    for allowed in [false, true] {
        let app = worker(allowed);
        let restart = app.command("queue:restart").await;
        app.scope(async || {
            let signal = "laravel:queue-restart";
            let central = cache::store("central").unwrap();
            assert_eq!(central.has(signal).await.unwrap(), allowed);
            assert_eq!(cache::has(signal).await.is_ok(), allowed);
            for key in [
                "laravel:queue-paused:memory:default",
                "laravel:job-errors:1",
            ] {
                assert_eq!(cache::has(key).await.is_ok(), allowed, "{key}");
            }
            // One other key among them, or a tenant's code, does not get in.
            assert!(cache::many::<String>([signal, "k"]).await.is_err());
            assert!(cache::has("laravel:queue-restarted").await.is_err());
            assert!(!at(Some("a"), cache::has(signal)).await.unwrap());
        })
        .await;
        if allowed {
            restart.assert_successful();
        } else {
            restart.assert_failed();
        }
    }
}
