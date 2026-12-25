//! A real worker, the context a tenant is read from, and the total limit.

use laravel::Application;
use laravel::context::add_hidden;
use laravel::queue::{Queueable, job};
use laravel::testing::MakesConsoleRequests;

use super::{Scratch, all, app, build};
use crate::errorlog::queue::Pending;
use crate::errorlog::store;
use crate::errorlog::{ErrorKind, Event, about_tenant, flush};
use crate::memory_queue::QUEUE;
use crate::middleware::test_support::serial;
use crate::queue::TENANT_MARKER;
use crate::tenant::TenantId;

/// In the testing environment every job goes to the default connection.
const QUEUED: [(&str, &str); 1] = [("QUEUE_CONNECTION", "memory")];

#[derive(Queueable)]
struct Failing {
    n: u32,
}

#[job]
impl Failing {
    async fn handle(self) -> laravel::Result<()> {
        let _ = self.n;
        Err(laravel::Error::msg("failed"))
    }
}

/// Dispatches one failing job from the current context and lets the real worker take it.
async fn fail_a_job(app: &Application, marker: Option<&'static str>, about: Option<&'static str>) {
    QUEUE.lock().expect("the queue").clear();
    app.scope(async move || {
        if let Some(id) = marker {
            add_hidden(TENANT_MARKER, id);
        }
        if let Some(id) = about {
            about_tenant(id);
        }
        laravel::queue::dispatch(Failing { n: 1 })
            .on_connection("memory")
            .await
            .expect("dispatches");
    })
    .await;
    app.command("queue:work memory --max-jobs 1 --stop-when-empty")
        .await
        .assert_successful();
}

// Holding the std lock across awaits is the point: the memory queue is one for all tests.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn a_real_worker_records_the_job_by_name_and_tenant() {
    let _serial = serial();
    let (app, _scratch) = app(&QUEUED).await;
    fail_a_job(&app, Some("acme"), None).await;
    app.scope(async || {
        flush().await;
        let entries = all().await;
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(
            (entries[0].kind.as_str(), entries[0].tenant.as_str()),
            ("job", "acme")
        );
        assert!(entries[0].place.contains("Failing"), "{entries:?}");
    })
    .await;
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn what_a_command_said_is_not_copied_into_the_jobs_it_dispatches() {
    let _serial = serial();
    let (app, _scratch) = app(&QUEUED).await;
    fail_a_job(&app, None, Some("acme")).await;
    app.scope(async || {
        flush().await;
        let entries = all().await;
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].tenant, "", "{entries:?}");
    })
    .await;
}

#[laravel::test]
async fn the_tenancy_marker_comes_before_what_a_command_said() {
    let (app, _scratch) = app(&[]).await;
    app.scope(async || {
        add_hidden(TENANT_MARKER, "globex");
        about_tenant("acme");
        laravel::report(laravel::Error::msg("failed"));
        flush().await;
        assert_eq!(all().await[0].tenant, "globex");
    })
    .await;
}

#[laravel::test]
async fn a_tenant_that_cannot_be_loaded_is_named_in_the_entry() {
    let (app, _scratch) = app(&[]).await;
    app.scope(async || {
        let id = TenantId::new("acme").expect("an id");
        let entered = crate::tenancy::within_tenant(&id, |_| async {}).await;
        assert!(entered.is_err());
        flush().await;
        let entries = all().await;
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].tenant, "acme");
    })
    .await;
}

#[laravel::test]
async fn over_the_total_the_table_is_trimmed_below_the_limit() {
    let (app, _scratch) = app(&[]).await;
    app.scope(async || {
        let conn = store::central().expect("central");
        for n in 0..41 {
            let event = Event::new(
                ErrorKind::Request,
                Some("acme"),
                &format!("r{n}"),
                "E",
                "failed",
                1_000 + n,
            );
            let pending = Pending {
                fingerprint: event.fingerprint(),
                event,
                hits: 1,
            };
            store::write(&conn, &pending, 100, 40)
                .await
                .expect("writes");
        }
        assert_eq!(all().await.len(), 38);
    })
    .await;
}

#[laravel::test]
async fn one_write_trims_at_most_twenty_owners() {
    let (app, _scratch) = app(&[]).await;
    app.scope(async || {
        let conn = store::central().expect("central");
        for n in 0..31 {
            let tenant = format!("t{n}");
            let event = Event::new(ErrorKind::Request, Some(&tenant), "r", "E", "failed", n);
            let pending = Pending {
                fingerprint: event.fingerprint(),
                event,
                hits: 1,
            };
            let max_rows = if n < 30 { 1_000 } else { 5 };
            store::write(&conn, &pending, 100, max_rows)
                .await
                .expect("writes");
        }
        assert_eq!(all().await.len(), 11);
    })
    .await;
}

#[laravel::test]
async fn a_failure_before_the_first_migration_leaves_the_database_alone() {
    let scratch = Scratch::new();
    let file = scratch.0.join("central.sqlite");
    let app = build(&[], &file);
    app.boot().await.expect("boots");
    app.scope(async || {
        laravel::report(laravel::Error::msg("failed"));
        flush().await;
    })
    .await;
    // A connection of the writer's own would create the file and switch it to WAL, at the same
    // time as the first `migrate` does, which then fails with "database is locked".
    assert_eq!(std::fs::metadata(&file).map_or(0, |data| data.len()), 0);
}
