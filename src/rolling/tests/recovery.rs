//! A worker whose process died, and one that only seemed dead.

use super::super::claim::Outcome;
use super::super::state::TenantEvent;
use super::*;

#[laravel::test]
async fn a_killed_rollout_goes_on_and_the_old_worker_can_do_nothing_more() {
    let fixture = Fixture::new(&FOUR).await;
    fixture
        .app
        .scope(async || {
            let old = rollouts().start(&one_by_one()).await.unwrap();
            // Killed in the middle of the canary.
            assert_eq!(old.claim(0).await, Ok(Some("a".to_owned())));
            assert_eq!(state_of("a").await, TenantState::Running);
            let busy = rollouts().resume().await.unwrap_err();
            assert!(matches!(busy, RolloutError::Busy(1..=60)), "{busy}");

            fixture.end_lease().await;
            let text = status().await.lines().join("\n");
            assert!(text.contains("No process works on it"), "{text}");
            let new = resumed().await;

            assert_eq!(old.claim(0).await, Err(RolloutError::TakenOver));
            let done = Outcome {
                event: TenantEvent::Migrated,
                applied: 2,
                message: None,
            };
            let late = old.finish("a", &done).await;
            assert_eq!(late, Err(RolloutError::TakenOver));
            assert_eq!(state_of("a").await, TenantState::Pending);
            let end = old.run(&*fixture.backend, &CancelToken::default()).await;
            assert_eq!(end, Err(RolloutError::TakenOver));
            assert!(fixture.backend.begun().is_empty());

            assert_eq!(run(&fixture, new).await, RolloutState::Completed);
            assert_eq!(fixture.backend.begun(), FOUR, "each tenant once");
            assert_eq!(status().await.tenants[0].attempts, 2);
        })
        .await;
}

#[laravel::test]
async fn a_cancelled_rollout_whose_process_died_ends_with_a_second_cancel() {
    let fixture = Fixture::new(&["a", "b"]).await;
    fixture
        .app
        .scope(async || {
            let worker = rollouts().start(&one_by_one()).await.unwrap();
            worker.claim(0).await.unwrap();
            assert_eq!(rollouts().cancel().await, Ok(RolloutState::Cancelling));
            fixture.end_lease().await;
            assert_eq!(rollouts().cancel().await, Ok(RolloutState::Cancelled));
            let text = status().await.lines().join("\n");
            assert!(text.contains("a (canary): interrupted"), "{text}");
        })
        .await;
}

#[laravel::test]
async fn a_worker_renews_its_lease_during_a_long_migration() {
    let fixture = Fixture::new(&["a"]).await;
    fixture.backend.slow.store(1500, Ordering::SeqCst);
    fixture
        .app
        .scope(async || {
            let worker = rollouts().lease(4).start(&one_by_one()).await.unwrap();
            fixture.end_lease().await;
            let look = async {
                sleep(Duration::from_millis(1300)).await;
                let busy = rollouts().resume().await.unwrap_err();
                assert!(matches!(busy, RolloutError::Busy(1..=4)), "{busy}");
            };
            let (end, ()) = join(run(&fixture, worker), look).await;
            assert_eq!(end, RolloutState::Completed);
        })
        .await;
}

#[laravel::test]
async fn a_central_database_error_lets_go_of_the_rollout() {
    let fixture = Fixture::new(&["a", "b"]).await;
    fixture
        .app
        .scope(async || {
            let worker = rollouts().start(&one_by_one()).await.unwrap();
            fixture
                .sql("UPDATE tenant_rollout_tenants SET state = 'nonsense' WHERE tenant_id = 'b'")
                .await;
            let end = worker.run(&*fixture.backend, &CancelToken::default()).await;
            assert!(matches!(end, Err(RolloutError::Store(_))), "{end:?}");
            assert!(
                fixture.backend.begun().is_empty(),
                "a bad row stops the work"
            );
            fixture
                .sql("UPDATE tenant_rollout_tenants SET state = 'pending' WHERE tenant_id = 'b'")
                .await;
            // No wait for the lease.
            let end = run(&fixture, resumed().await).await;
            assert_eq!(end, RolloutState::Completed);
        })
        .await;
}
