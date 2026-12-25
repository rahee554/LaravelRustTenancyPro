//! Work that goes on after its tenant's own work ended, on SQLite tenants with one row each.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::stream::StreamExt as _;
use laravel::task;

use super::*;
use crate::run_each::fixtures::{Fixture, owners};

/// An application with the job runtime of `fixture`.
pub(super) fn application(fixture: &Fixture) -> laravel::Application {
    let runtime = fixture.runtime.clone();
    fixture.application(|app| {
        app.instance(runtime);
    })
}

#[laravel::test]
async fn a_spawned_task_reads_its_own_tenant_after_the_work_that_started_it_ended() {
    let fixture = Fixture::new(&["a", "b"], 2);
    application(&fixture)
        .scope(async || {
            let mut tasks = Vec::new();
            for tenant in ["a", "b"] {
                let task = within_tenant(&id(tenant), |_| async {
                    spawn(async {
                        let before = owners().await?;
                        task::sleep(Duration::from_millis(100)).await;
                        Ok::<_, laravel::Error>((before, owners().await?, seen()))
                    })
                })
                .await;
                tasks.push((tenant, task.unwrap().unwrap()));
            }
            assert_eq!(seen(), central());
            assert_eq!(fixture.pools.stats().leases, 2, "the tasks hold the pools");
            for (tenant, task) in tasks {
                let found = task.await.unwrap().unwrap();
                let own = tenant.to_owned();
                assert_eq!(found, (own.clone(), own, in_tenant(tenant)));
            }
            assert_eq!(fixture.pools.stats().leases, 0);
        })
        .await;
}

/// The budget has room for one pool. A held pool is not taken away for another tenant.
#[laravel::test]
async fn a_held_pool_is_not_given_to_another_tenant() {
    let fixture = Fixture::new(&["a", "b"], 1);
    application(&fixture)
        .scope(async || {
            let held = within_tenant(&id("a"), |_| async { hold() }).await;
            let held = held.unwrap().unwrap();
            let refused = within_tenant(&id("b"), |_| async {}).await;
            assert_eq!(
                refused,
                Err(NoTenant::Unavailable("tenant connections are busy"))
            );
            assert_eq!(held.run(owners()).await.unwrap(), "a");
            let rows = within_tenant(&id("b"), |_| owners()).await;
            assert_eq!(rows.unwrap().unwrap(), "b");
        })
        .await;
}

/// Tries to go on after the tenant's own work has ended.
async fn late() -> (Option<NoTenant>, Result<String, String>) {
    task::sleep(Duration::from_millis(100)).await;
    (hold().err(), owners().await.map_err(|e| e.to_string()))
}

/// The two ways to start a task without the helper. Tenant a's pool is gone when they query.
#[laravel::test]
async fn without_the_helper_a_task_fails_and_reads_no_other_database() {
    let fixture = Fixture::new(&["a", "b"], 1);
    application(&fixture)
        .scope(async || {
            // In a tuple: the task is not awaited in the tenant.
            let framework = within_tenant(&id("a"), |_| async { (task::spawn(late()),) }).await;
            let (framework,) = framework.unwrap();
            let raw = within_tenant(&id("a"), |_| async {
                let state = tokio::spawn(async { current_tenant() });
                (state, tokio::spawn(owners()))
            })
            .await;
            let (state, query) = raw.unwrap();
            within_tenant(&id("b"), |_| owners())
                .await
                .unwrap()
                .unwrap();

            let (held, rows) = framework.await.unwrap();
            assert_eq!(held, Some(NoTenant::Ended));
            let error = rows.unwrap_err();
            assert!(error.contains("tenant:a"), "{error}");

            assert_eq!(state.await.unwrap(), Err(NoTenant::OutsideApplication));
            assert!(query.await.unwrap_err().is_panic(), "no application there");
        })
        .await;
}

/// Records where it is dropped.
struct Dropped(Arc<Mutex<Vec<Place>>>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.lock().unwrap().push(seen());
    }
}

#[laravel::test]
async fn a_stream_is_read_and_dropped_in_its_tenant() {
    let fixture = Fixture::new(&["a"], 1);
    application(&fixture)
        .scope(async || {
            for read_to_the_end in [true, false] {
                let drops = Arc::new(Mutex::new(Vec::new()));
                let guard = Dropped(Arc::clone(&drops));
                let rows = laravel::stream::stream! {
                    let _guard = guard;
                    for _ in 0..2 {
                        yield owners().await.unwrap();
                    }
                };
                let rows = within_tenant(&id("a"), |_| async { stream(rows) }).await;
                let mut rows = Box::pin(rows.unwrap().unwrap());
                assert_eq!(rows.next().await.as_deref(), Some("a"));
                assert_eq!(fixture.pools.stats().leases, 1);
                if read_to_the_end {
                    assert_eq!(rows.next().await.as_deref(), Some("a"));
                    assert_eq!(rows.next().await, None);
                    assert_eq!(rows.next().await, None, "it stays ended");
                    assert_eq!(fixture.pools.stats().leases, 0, "given back at the end");
                }
                // What the server does when the client disconnects.
                drop(rows);
                assert_eq!(*drops.lock().unwrap(), [in_tenant("a")]);
                assert_eq!(fixture.pools.stats().leases, 0);
            }
        })
        .await;
}

/// `on_finish` callbacks of held work run in the tenant, before the pool is given back.
#[laravel::test]
async fn finish_callbacks_of_held_work_run_in_the_tenant() {
    let fixture = Fixture::new(&["a"], 1);
    application(&fixture)
        .scope(async || {
            let rows = Arc::new(Mutex::new(Vec::new()));
            for _ in 0..2 {
                let rows = Arc::clone(&rows);
                let held = within_tenant(&id("a"), |_| async { hold() }).await;
                let work = held.unwrap().unwrap().run(async move {
                    laravel::context::on_finish(move || async move {
                        let found = owners().await?;
                        rows.lock().unwrap().push(found);
                        Ok(())
                    });
                });
                work.await;
            }
            assert_eq!(*rows.lock().unwrap(), ["a", "a"]);
            assert_eq!(fixture.pools.stats().leases, 0);
        })
        .await;
}
