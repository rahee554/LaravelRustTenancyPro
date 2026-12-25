//! Runs a job's items one after another, keeps its heartbeat and passes on a cancel.

use std::time::Duration;

use laravel::db::Connection;

use super::context::{self, ItemContext};
use super::{JobKind, Options, guard};
use crate::admin_console::role::AdminRole;
use crate::admin_console::store::audit::{self, Entry, Outcome};
use crate::admin_console::store::jobs as store;
use crate::admin_console::{audit_log, central, now};
use crate::backend::BoxFuture;
use crate::logging::Redactor;
use crate::ops::backup::StopFlag;

/// How often a running job writes its heartbeat and looks for a cancel.
const TICK: Duration = Duration::from_secs(2);

/// The background task of one job.
pub(super) async fn run(id: String) -> laravel::Result<()> {
    if let Err(error) = work(&id).await {
        // The heartbeat stops, so the job is shown as interrupted.
        audit_log::log_failure("job", &error);
    }
    Ok(())
}

async fn work(id: &str) -> laravel::Result<()> {
    let conn = central()?;
    let Some(job) = store::find(&conn, id).await? else {
        return Ok(());
    };
    if !store::begin(&conn, id, now()).await? {
        return Ok(());
    }
    let kind = JobKind::parse(&job.kind);
    let least = kind.map_or(AdminRole::Operator, JobKind::role);
    let mut failed = false;
    let mut cancelled = false;
    for item in store::items(&conn, id).await? {
        if item.status != store::QUEUED {
            continue;
        }
        let after_failure = failed && job.stop_on_failure;
        if let Some((status, words)) =
            guard::before_item(&conn, id, &job.actor, least, after_failure).await?
        {
            cancelled |= status == store::CANCELLED;
            store::end_item(&conn, id, item.position, status, words, now()).await?;
            continue;
        }
        if !store::start_item(&conn, id, item.position, now()).await? {
            continue;
        }
        let ctx = ItemContext {
            job_id: id.to_owned(),
            position: item.position,
            target: item.target,
            actor: job.actor.clone(),
            options: Options::decode(job.options.clone()),
            stop: StopFlag::default(),
        };
        let result = watch(&conn, kind, &ctx).await;
        let (status, message) = match result {
            Ok(message) => (store::DONE, message),
            Err(message) if ctx.stop.is_stopped() => (store::CANCELLED, message),
            Err(message) => (store::FAILED, message),
        };
        failed |= status == store::FAILED;
        cancelled |= status == store::CANCELLED;
        let message = context::safe(&message);
        if status == store::FAILED {
            use crate::errorlog::{self, ErrorKind};
            let (kind, place) = match kind {
                Some(JobKind::Migrate) => (ErrorKind::Migration, JobKind::Migrate.action()),
                Some(JobKind::Backup) => (ErrorKind::Backup, JobKind::Backup.action()),
                other => (ErrorKind::ConsoleJob, other.map_or("job", JobKind::action)),
            };
            errorlog::record(
                kind,
                crate::admin_console::sizes::tenant_of(&ctx.target),
                place,
                "JobItemFailed",
                &message,
            )
            .await;
        }
        store::end_item(&conn, id, item.position, status, &message, now()).await?;
    }
    let (status, outcome) = if failed {
        (store::FAILED, Outcome::Failed)
    } else if cancelled {
        (store::CANCELLED, Outcome::Failed)
    } else {
        (store::DONE, Outcome::Done)
    };
    store::end(&conn, id, status, now()).await?;
    let entry = Entry {
        at: now(),
        actor: &job.actor,
        ip: "",
        action: kind.map_or("job", JobKind::action),
        target: "",
        outcome,
        job_id: Some(id),
        detail: status,
    };
    audit::append(&conn, &entry, &Redactor::default()).await
}

/// The item's work, with a heartbeat while it runs.
async fn watch(
    conn: &Connection,
    kind: Option<JobKind>,
    ctx: &ItemContext,
) -> Result<String, String> {
    let Some(kind) = kind else {
        return Err("This version does not know this kind of job.".to_owned());
    };
    let look = || -> BoxFuture<'_, laravel::Result<bool>> {
        Box::pin(async move {
            if let Err(error) = store::beat(conn, &ctx.job_id, now()).await {
                audit_log::log_failure("job heartbeat", &error);
            }
            guard::cancel_asked(conn, &ctx.job_id).await
        })
    };
    guard::follow(kind.run(ctx), TICK, &ctx.stop, look).await
}
