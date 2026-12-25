//! Offline tests of a rollout, on a SQLite central database with the real central migrations.

use std::sync::atomic::Ordering;
use std::time::Duration;

use futures_util::future::join;
use laravel::task::sleep;

use super::fixtures::{EXPECTED, Fixture};
use super::*;
use crate::run_each::CancelToken;

mod changes;
mod control;
mod recovery;

const FOUR: [&str; 4] = ["a", "b", "c", "d"];

/// What another process has: its own handle on the same tables.
fn rollouts() -> Rollouts {
    Rollouts::new("central")
}

/// One canary, then one tenant at a time.
fn one_by_one() -> RolloutPlan {
    RolloutPlan {
        batch_size: 1,
        ..RolloutPlan::default()
    }
}

async fn run(fixture: &Fixture, worker: RolloutWorker) -> RolloutState {
    let end = worker.run(&*fixture.backend, &CancelToken::default()).await;
    end.expect("the rollout can be worked on")
}

async fn resumed() -> RolloutWorker {
    match rollouts().resume().await.expect("may be resumed") {
        Resumed::Work(worker) => worker,
        Resumed::ByItsProcess => panic!("no other process works on it"),
    }
}

async fn status() -> RolloutStatus {
    let status = rollouts().status().await.expect("readable");
    status.expect("there is a rollout")
}

async fn state_of(tenant: &str) -> TenantState {
    let status = status().await;
    let found = status.tenants.iter().find(|t| t.tenant == tenant);
    found.expect("the tenant is in the rollout").state
}

/// Waits until the migrations of `tenant` have begun.
async fn begun(fixture: &Fixture, tenant: &str) {
    for _ in 0..500 {
        if fixture.backend.begun().iter().any(|t| t == tenant) {
            return;
        }
        sleep(Duration::from_millis(10)).await;
    }
    panic!("{tenant} was never started");
}

#[laravel::test]
async fn a_failed_canary_stops_everything_and_a_retry_goes_on_from_there() {
    let fixture = Fixture::new(&FOUR).await;
    fixture.backend.failing.lock().unwrap().insert("a");
    fixture
        .app
        .scope(async || {
            let worker = rollouts().start(&RolloutPlan::default()).await.unwrap();
            assert_eq!(run(&fixture, worker).await, RolloutState::CanaryFailed);
            assert_eq!(fixture.backend.begun(), ["a"], "no other tenant is touched");
            for untouched in ["b", "c", "d"] {
                assert_eq!(state_of(untouched).await, TenantState::Pending);
                assert!(fixture.backend.recorded(untouched).is_empty());
            }
            let text = status().await.lines().join("\n");
            assert!(text.contains("a (canary): failed"), "{text}");
            assert!(text.contains("migration `inv_1`"), "{text}");
            assert!(
                !text.contains("hunter2"),
                "a database message is not kept: {text}"
            );

            fixture.backend.failing.lock().unwrap().clear();
            let Resumed::Work(worker) = rollouts().retry().await.unwrap() else {
                panic!("nobody else works on it");
            };
            assert_eq!(run(&fixture, worker).await, RolloutState::Completed);
            for tenant in FOUR {
                assert_eq!(fixture.backend.recorded(tenant), EXPECTED);
            }
            assert_eq!(status().await.tenants[0].attempts, 2);
        })
        .await;
}

#[laravel::test]
async fn batches_run_one_after_the_other_and_their_tenants_at_the_same_time() {
    let fixture = Fixture::new(&["a", "b", "c", "d", "e"]).await;
    fixture.backend.slow.store(100, Ordering::SeqCst);
    fixture
        .app
        .scope(async || {
            let plan = RolloutPlan {
                batch_size: 2,
                batch_pause: 1,
                ..RolloutPlan::default()
            };
            let worker = rollouts().start(&plan).await.unwrap();
            assert_eq!(run(&fixture, worker).await, RolloutState::Completed);
            assert_eq!(fixture.backend.most(), 2);
            let mut begun = fixture.backend.begun();
            begun[1..3].sort();
            begun[3..5].sort();
            assert_eq!(begun, ["a", "b", "c", "d", "e"]);
            let status = status().await;
            assert!(status.succeeded() && !status.worked_on);
            let batches: Vec<i64> = status.tenants.iter().map(|t| t.batch).collect();
            assert_eq!(batches, [0, 1, 1, 2, 2]);
        })
        .await;
}

#[laravel::test]
async fn a_later_failure_or_panic_is_recorded_and_the_others_go_on() {
    let fixture = Fixture::new(&FOUR).await;
    fixture.backend.failing.lock().unwrap().insert("b");
    fixture.backend.panicking.lock().unwrap().insert("c");
    fixture
        .app
        .scope(async || {
            let worker = rollouts().start(&one_by_one()).await.unwrap();
            assert_eq!(run(&fixture, worker).await, RolloutState::Completed);
            let status = status().await;
            assert!(!status.succeeded());
            assert_eq!(status.count(TenantState::Failed), 2);
            assert_eq!(state_of("d").await, TenantState::Done);
            let text = status.lines().join("\n");
            assert!(text.contains("c: failed: the migration panicked"), "{text}");
            assert!(text.contains("tenant:rollout retry"), "{text}");

            // Only the failed ones have another turn.
            fixture.backend.failing.lock().unwrap().clear();
            fixture.backend.panicking.lock().unwrap().clear();
            let Resumed::Work(worker) = rollouts().retry().await.unwrap() else {
                panic!("nobody else works on it");
            };
            assert_eq!(run(&fixture, worker).await, RolloutState::Completed);
            assert_eq!(fixture.backend.begun(), ["a", "b", "c", "d", "b", "c"]);
            let nothing = rollouts().retry().await.unwrap_err();
            assert_eq!(nothing, RolloutError::NothingToRetry);
        })
        .await;
}
