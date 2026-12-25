use std::sync::atomic::Ordering;

use laravel::testing::MakesConsoleRequests;

use super::*;
use crate::rolling::fixtures::{EXPECTED, Fixture};

#[laravel::test]
async fn start_migrates_every_tenant_and_status_shows_it() {
    let fixture = Fixture::new(&["a", "b", "c"]).await;
    let none = fixture.app.command("tenant:rollout status").await;
    none.assert_successful()
        .assert_output_contains("There is no rollout yet.");
    fixture
        .app
        .command("tenant:rollout start --canary-tenant=b --batch=2")
        .await
        .assert_successful()
        .assert_output_contains("Rollout 1 is running")
        .assert_output_contains("Rollout 1: completed")
        .assert_output_contains("3 tenants: 3 done, 0 failed");
    assert_eq!(fixture.backend.begun()[0], "b");
    for tenant in ["a", "b", "c"] {
        assert_eq!(fixture.backend.recorded(tenant), EXPECTED);
    }
    for finished in ["pause", "resume", "cancel"] {
        fixture
            .app
            .command(&format!("tenant:rollout {finished}"))
            .await
            .assert_failed()
            .assert_error_output_contains("the last rollout is completed");
    }
}

#[laravel::test]
async fn a_failed_canary_fails_the_command_and_retry_finishes_it() {
    let fixture = Fixture::new(&["a", "b"]).await;
    fixture.backend.failing.lock().unwrap().insert("a");
    fixture
        .app
        .command("tenant:rollout start")
        .await
        .assert_exit_code(1)
        .assert_output_contains("stopped at the canary")
        .assert_output_contains("1 waiting")
        .assert_output_missing("hunter2");
    assert_eq!(fixture.backend.begun(), ["a"]);
    fixture.backend.failing.lock().unwrap().clear();
    fixture
        .app
        .command("tenant:rollout retry")
        .await
        .assert_successful()
        .assert_output_contains("2 done");
}

#[laravel::test]
async fn an_interrupt_pauses_and_resume_goes_on() {
    let fixture = Fixture::new(&["a", "b"]).await;
    fixture.backend.slow.store(200, Ordering::SeqCst);
    fixture
        .app
        .command("tenant:rollout start --batch=1")
        .sends_signal(Signal::Interrupt)
        .await
        .assert_exit_code(130)
        .assert_output_contains("Rollout 1: paused");
    fixture
        .app
        .command("tenant:rollout resume")
        .await
        .assert_successful()
        .assert_output_contains("Rollout 1: completed");
}

#[laravel::test]
async fn wrong_options_and_a_missing_backend_save_nothing() {
    let fixture = Fixture::with(&["a"], |_, _| {}).await;
    for bad in [
        "tenant:rollout start",
        "tenant:rollout start --batch=0",
        "tenant:rollout start --batch=101",
        "tenant:rollout start --canary=1 --canary-tenant=a",
        "tenant:rollout pause --batch=2",
        "tenant:rollout",
        "tenant:rollout stop",
    ] {
        fixture.app.command(bad).await.assert_failed();
    }
    fixture
        .app
        .command("tenant:rollout status")
        .await
        .assert_successful()
        .assert_output_contains("There is no rollout yet.");
}
