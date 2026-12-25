//! The job runner's guards, on the tables themselves.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use laravel::db::col;

use super::{Scratch, TOKEN, central};
use crate::admin_console::jobs::{JobKind, guard, settle};
use crate::admin_console::now;
use crate::admin_console::role::AdminRole;
use crate::admin_console::store::audit::{Entry, Outcome};
use crate::admin_console::store::{jobs as store, operators, sessions};
use crate::backend::BoxFuture;
use crate::ops::backup::StopFlag;
use crate::secret::Secret;

/// A queued job of one target, its heartbeat at `beat`.
async fn job(id: &str, target: &str, beat: i64) {
    let conn = central();
    let new = store::NewJob {
        id,
        request_key: id,
        kind: "backup",
        actor: "alice",
        options: "",
        stop_on_failure: false,
        now: beat,
    };
    store::insert(&conn, &new, &[target.to_owned()], &[])
        .await
        .expect("stores");
}

async fn state(id: &str) -> (String, i64) {
    let row = central()
        .table("tenancy_admin_jobs")
        .select(["status", "heartbeat_at"])
        .filter(col("id").eq(id))
        .first::<(String, i64)>()
        .await
        .expect("reads");
    row.expect("the job")
}

async fn operator(role: AdminRole) {
    operators::save(&central(), &Secret::new(TOKEN), "alice", role, now())
        .await
        .expect("saves");
}

#[laravel::test]
async fn a_job_that_cannot_start_ends_alone_and_is_recorded() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        job("other", "a", now()).await;
        job("new", "b", now()).await;
        let entry = Entry {
            at: now(),
            actor: "alice",
            ip: "",
            action: "tenant.backup",
            target: "b",
            outcome: Outcome::Started,
            job_id: Some("new"),
            detail: "",
        };
        let launched = Err(laravel::Error::msg("shutting down"));
        assert!(settle(&conn, &entry, launched).await.is_err());
        assert_eq!(state("new").await.0, "failed");
        assert_eq!(state("other").await.0, "queued");
        assert_eq!(store::holder(&conn, "b").await.expect("reads"), None);
        let held = store::holder(&conn, "a").await.expect("reads");
        assert_eq!(held.as_deref(), Some("other"));
        let failed = conn
            .table("tenancy_admin_audit")
            .filter(col("job_id").eq("new"))
            .filter(col("outcome").eq("failed"))
            .count()
            .await
            .expect("counts");
        assert_eq!(failed, 1);
    })
    .await;
}

#[laravel::test]
async fn a_heartbeat_written_meanwhile_saves_the_job() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        let time = now();
        job("alive", "a", time).await;
        // It was listed as lost, then wrote a heartbeat.
        let limit = time - store::STALE_AFTER;
        assert!(
            !store::interrupt(&conn, "alive", limit, time)
                .await
                .expect("runs")
        );
        assert_eq!(state("alive").await.0, "queued");
        assert!(store::holder(&conn, "a").await.expect("reads").is_some());
        assert!(
            store::interrupt(&conn, "alive", time + 1, time)
                .await
                .expect("runs")
        );
        assert_eq!(state("alive").await.0, "interrupted");
        assert!(store::holder(&conn, "a").await.expect("reads").is_none());
    })
    .await;
}

/// An application with a running job of `alice`, who is an operator. Its heartbeat is old.
async fn running(scratch: &Scratch) -> laravel::Application {
    drop(scratch.migrated().await);
    // Roles are sealed under the token.
    let app = scratch.app(&[("TENANCY_PRO_ADMIN_TOKEN", TOKEN)]);
    app.boot().await.expect("boots");
    app.scope(async || {
        operator(AdminRole::Operator).await;
        job("long", "a", 5).await;
        assert!(store::begin(&central(), "long", 5).await.expect("begins"));
    })
    .await;
    app
}

async fn skip(actor: &str, least: AdminRole) -> Option<&'static str> {
    let skip = guard::before_item(&central(), "long", actor, least, false).await;
    skip.expect("asks").map(|skip| skip.0)
}

#[laravel::test]
async fn every_item_writes_a_heartbeat_first() {
    let scratch = Scratch::new();
    let app = running(&scratch).await;
    app.scope(async || {
        assert_eq!(skip("alice", AdminRole::Operator).await, None);
        // Creating a tenant is an owner's work, also when the item's turn comes.
        let owner = JobKind::Create.role();
        assert_eq!(skip("alice", owner).await, Some("cancelled"));
        assert!(state("long").await.1 > 5);
    })
    .await;
}

#[laravel::test]
async fn an_item_does_not_run_for_an_operator_who_may_no_longer() {
    let scratch = Scratch::new();
    let app = running(&scratch).await;
    app.scope(async || {
        operator(AdminRole::Viewer).await;
        assert_eq!(skip("alice", AdminRole::Operator).await, Some("cancelled"));
        assert_eq!(skip("nobody", AdminRole::Operator).await, Some("cancelled"));
    })
    .await;
}

#[laravel::test]
async fn a_failing_heartbeat_does_not_drop_the_work() {
    let looked = AtomicU32::new(0);
    let work = async {
        while looked.load(Ordering::SeqCst) < 3 {
            laravel::task::sleep(Duration::from_millis(5)).await;
        }
        7
    };
    let look = || -> BoxFuture<'_, laravel::Result<bool>> {
        looked.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(laravel::Error::msg("the database is away")) })
    };
    let stop = StopFlag::default();
    let done = guard::follow(work, Duration::from_millis(10), &stop, look).await;
    assert_eq!(done, 7);
    assert!(!stop.is_stopped());
}

/// With one central connection, the watch can wait for the one the work holds.
#[laravel::test]
async fn a_watch_that_waits_for_the_work_does_not_stop_it() {
    let looked = AtomicU32::new(0);
    let work = async {
        while looked.load(Ordering::SeqCst) == 0 {
            laravel::task::sleep(Duration::from_millis(5)).await;
        }
        laravel::task::sleep(Duration::from_millis(20)).await;
        7
    };
    let look = || -> BoxFuture<'_, laravel::Result<bool>> {
        looked.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::pending())
    };
    let stop = StopFlag::default();
    let followed = guard::follow(work, Duration::from_millis(5), &stop, look);
    let done = laravel::task::timeout(Duration::from_secs(5), followed).await;
    assert_eq!(done.ok(), Some(7));
}

#[laravel::test]
async fn codes_sent_together_get_five_tries_in_all() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    app.scope(async || {
        let conn = central();
        let (key, id) = (Secret::new("the-key"), Secret::new("an-id"));
        sessions::create(&conn, &key, &id, "alice", now(), 1_000)
            .await
            .expect("creates");
        let found = sessions::find(&conn, &key, "an-id", now(), 900).await;
        let session = found.expect("reads").expect("the session");
        let tries = (0..12).map(|_| sessions::claim_try(&conn, &session));
        let taken = futures_util::future::join_all(tries).await;
        let taken = taken
            .into_iter()
            .filter(|t| *t.as_ref().expect("runs"))
            .count();
        assert_eq!(taken, 5);
        // The right code on the fifth try still renews the session.
        let renewed = sessions::renew(&conn, &key, &session, &Secret::new("next"), now()).await;
        assert!(renewed.expect("renews"));
    })
    .await;
}
