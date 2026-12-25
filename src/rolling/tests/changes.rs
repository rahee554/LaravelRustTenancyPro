//! Tenants that are created, suspended or deleted while the rollout runs.

use super::*;

#[laravel::test]
async fn a_tenant_created_suspended_or_deleted_meanwhile_is_handled_and_reported() {
    let fixture = Fixture::new(&FOUR).await;
    fixture
        .app
        .scope(async || {
            let worker = rollouts().start(&one_by_one()).await.unwrap();
            for change in [
                "UPDATE tenants SET status = 'suspended' WHERE id = 'b'",
                "DELETE FROM tenants WHERE id = 'c'",
                "INSERT INTO tenants (id, status) VALUES ('new', 'active')",
            ] {
                fixture.sql(change).await;
            }
            assert_eq!(run(&fixture, worker).await, RolloutState::Completed);
            assert_eq!(fixture.backend.begun(), ["a", "d", "new"]);
            assert_eq!(state_of("c").await, TenantState::Gone);
            let text = status().await.lines().join("\n");
            assert!(text.contains("b: skipped: suspended"), "{text}");
            assert!(text.contains("c: gone"), "{text}");
            assert!(
                text.contains("new (created during the rollout): done"),
                "{text}"
            );

            fixture
                .sql("UPDATE tenants SET status = 'active' WHERE id = 'b'")
                .await;
            let Resumed::Work(worker) = rollouts().retry().await.unwrap() else {
                panic!("nobody else works on it");
            };
            assert_eq!(run(&fixture, worker).await, RolloutState::Completed);
            assert_eq!(fixture.backend.recorded("b"), EXPECTED);
        })
        .await;
}

#[laravel::test]
async fn a_tenant_deleted_during_its_own_migration_is_gone_not_failed() {
    let fixture = Fixture::new(&["a", "b"]).await;
    fixture.backend.failing.lock().unwrap().insert("b");
    fixture.backend.slow.store(300, Ordering::SeqCst);
    fixture
        .app
        .scope(async || {
            let worker = rollouts().start(&one_by_one()).await.unwrap();
            let delete = async {
                begun(&fixture, "b").await;
                fixture.sql("DELETE FROM tenants WHERE id = 'b'").await;
            };
            let (end, ()) = join(run(&fixture, worker), delete).await;
            assert_eq!(end, RolloutState::Completed);
            assert_eq!(state_of("b").await, TenantState::Gone);
        })
        .await;
}

/// A canary that was not migrated proves nothing, so nobody else may start.
#[laravel::test]
async fn a_canary_that_is_suspended_or_deleted_stops_the_rollout() {
    for change in [
        "UPDATE tenants SET status = 'suspended' WHERE id = 'a'",
        "DELETE FROM tenants WHERE id = 'a'",
    ] {
        let fixture = Fixture::new(&["a", "b"]).await;
        fixture
            .app
            .scope(async || {
                let worker = rollouts().start(&one_by_one()).await.unwrap();
                fixture.sql(change).await;
                assert_eq!(run(&fixture, worker).await, RolloutState::CanaryFailed);
                assert!(fixture.backend.begun().is_empty());
            })
            .await;
    }
}
