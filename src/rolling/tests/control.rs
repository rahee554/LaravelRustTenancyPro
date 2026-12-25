//! Pause, resume, cancel and an interrupt, while a tenant is being migrated.

use laravel::context::add_hidden;

use super::*;
use crate::queue::TENANT_MARKER;

#[laravel::test]
async fn a_pause_from_elsewhere_finishes_the_running_tenant_and_starts_no_other() {
    let fixture = Fixture::new(&FOUR).await;
    fixture.backend.slow.store(200, Ordering::SeqCst);
    fixture
        .app
        .scope(async || {
            let worker = rollouts().start(&one_by_one()).await.unwrap();
            let pause = async {
                begun(&fixture, "b").await;
                assert_eq!(rollouts().pause().await, Ok(RolloutState::Paused));
                assert_eq!(state_of("b").await, TenantState::Running, "not cut off");
            };
            let (end, ()) = join(run(&fixture, worker), pause).await;
            assert_eq!(end, RolloutState::Paused);
            assert_eq!(fixture.backend.recorded("b"), EXPECTED);
            assert_eq!(state_of("b").await, TenantState::Done);
            assert_eq!(fixture.backend.begun(), ["a", "b"]);
            assert!(!status().await.worked_on);

            let end = run(&fixture, resumed().await).await;
            assert_eq!(end, RolloutState::Completed);
            assert_eq!(fixture.backend.begun(), FOUR);
        })
        .await;
}

#[laravel::test]
async fn a_resume_before_the_worker_left_lets_that_worker_go_on() {
    let fixture = Fixture::new(&["a", "b"]).await;
    fixture.backend.slow.store(200, Ordering::SeqCst);
    fixture
        .app
        .scope(async || {
            let worker = rollouts().start(&one_by_one()).await.unwrap();
            let pause = async {
                begun(&fixture, "a").await;
                rollouts().pause().await.unwrap();
                let resumed = rollouts().resume().await.unwrap();
                assert!(matches!(resumed, Resumed::ByItsProcess));
            };
            let (end, ()) = join(run(&fixture, worker), pause).await;
            assert_eq!(end, RolloutState::Completed);
            assert_eq!(fixture.backend.begun(), ["a", "b"]);
        })
        .await;
}

#[laravel::test]
async fn a_cancel_waits_for_the_running_tenant_before_another_rollout_may_start() {
    let fixture = Fixture::new(&FOUR).await;
    fixture.backend.slow.store(200, Ordering::SeqCst);
    fixture
        .app
        .scope(async || {
            let worker = rollouts().start(&one_by_one()).await.unwrap();
            let cancel = async {
                begun(&fixture, "b").await;
                assert_eq!(rollouts().cancel().await, Ok(RolloutState::Cancelling));
                let second = rollouts().start(&one_by_one()).await.unwrap_err();
                assert_eq!(second, RolloutError::Unfinished);
                assert!(rollouts().resume().await.is_err());
            };
            let (end, ()) = join(run(&fixture, worker), cancel).await;
            assert_eq!(end, RolloutState::Cancelled);
            assert_eq!(state_of("b").await, TenantState::Done);
            assert_eq!(state_of("c").await, TenantState::Pending);
            assert_eq!(fixture.backend.begun(), ["a", "b"]);

            let worker = rollouts().start(&one_by_one()).await.unwrap();
            assert_eq!(worker.rollout(), 2);
            // Nobody is running a tenant: a cancel ends it at once.
            assert_eq!(rollouts().cancel().await, Ok(RolloutState::Cancelled));
            assert_eq!(run(&fixture, worker).await, RolloutState::Cancelled);
            assert_eq!(fixture.backend.begun(), ["a", "b"]);
        })
        .await;
}

#[laravel::test]
async fn an_interrupt_finishes_the_running_tenant_and_pauses() {
    let fixture = Fixture::new(&FOUR).await;
    fixture.backend.slow.store(200, Ordering::SeqCst);
    fixture
        .app
        .scope(async || {
            let worker = rollouts().start(&one_by_one()).await.unwrap();
            let token = CancelToken::default();
            let stop = async {
                begun(&fixture, "a").await;
                token.cancel();
            };
            let (end, ()) = join(worker.run(&*fixture.backend, &token), stop).await;
            assert_eq!(end, Ok(RolloutState::Paused));
            assert_eq!(state_of("a").await, TenantState::Done);
            assert_eq!(fixture.backend.begun(), ["a"]);
        })
        .await;
}

#[laravel::test]
async fn nothing_is_done_without_a_rollout_without_tenants_or_inside_a_tenant() {
    let fixture = Fixture::new(&[]).await;
    fixture
        .app
        .scope(async || {
            assert_eq!(rollouts().status().await, Ok(None));
            assert_eq!(rollouts().pause().await, Err(RolloutError::NoRollout));
            let none = rollouts().start(&one_by_one()).await.unwrap_err();
            assert_eq!(none, RolloutError::NoTenants);
            assert_eq!(rollouts().status().await, Ok(None), "nothing was saved");

            add_hidden(TENANT_MARKER, "a");
            assert_eq!(rollouts().status().await, Err(RolloutError::InsideTenant));
            assert_eq!(rollouts().cancel().await, Err(RolloutError::InsideTenant));
        })
        .await;
}
