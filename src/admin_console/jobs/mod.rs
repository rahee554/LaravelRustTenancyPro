//! Long runs (ADR-0013 section 11): a POST stores a job and its items, the run continues as a
//! background task of this process, and pages read its progress from the tables.

mod context;
pub(crate) mod guard;
mod kinds;
mod options;
mod runner;

use laravel::db::Connection;

use super::audit_log;
use super::auth::random;
use super::front::Arrival;
use super::routes::JOB_ID_LENGTH;
use super::store::audit::{self, Entry, Outcome};
use super::store::jobs as store;
use crate::logging::Redactor;

pub(crate) use context::ItemContext;
pub(crate) use kinds::JobKind;
pub(crate) use options::Options;

/// Characters of the hidden field that makes a form's second submit the same job.
pub(crate) const REQUEST_KEY_LENGTH: usize = 48;

/// A run that was asked for.
#[derive(Debug)]
pub(crate) struct NewRun<'a> {
    pub(crate) kind: JobKind,
    /// Tenant ids, in the order they run. At most 80 characters each.
    pub(crate) targets: &'a [String],
    pub(crate) options: Options,
    pub(crate) stop_on_failure: bool,
    /// The form's hidden key.
    pub(crate) request_key: &'a str,
}

/// What became of the request. Each holds the id of the job to show.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Started {
    New(String),
    /// The same form was sent before.
    Same(String),
    /// Every target is being worked on by this other job: nothing was started.
    Busy(String),
}

/// A key for one rendering of a form.
pub(crate) fn request_key() -> laravel::Result<String> {
    random(REQUEST_KEY_LENGTH)
}

/// Whether a posted key has the form of one [`request_key`] made.
pub(crate) fn is_request_key(value: &str) -> bool {
    value.len() == REQUEST_KEY_LENGTH && value.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Stores the job, its items and the `started` audit row in one transaction, then runs it in the
/// background. Without the audit row there is no job.
pub(crate) async fn start(
    conn: &Connection,
    arrival: &Arrival,
    actor: &str,
    new: NewRun<'_>,
) -> laravel::Result<Started> {
    store::expire(conn, arrival.now).await?;
    if let Some(id) = store::by_request(conn, new.request_key).await? {
        return Ok(Started::Same(id));
    }
    let mut busy = Vec::new();
    let mut other = None;
    for target in new.targets {
        if let Some(id) = store::holder(conn, target).await? {
            busy.push(target.clone());
            other = Some(id);
        }
    }
    if let Some(id) = other
        && busy.len() == new.targets.len()
    {
        return Ok(Started::Busy(id));
    }
    let id = random(JOB_ID_LENGTH)?;
    let options = new.options.encode();
    let job = store::NewJob {
        id: &id,
        request_key: new.request_key,
        kind: new.kind.as_str(),
        actor,
        options: &options,
        stop_on_failure: new.stop_on_failure,
        now: arrival.now,
    };
    let target = match new.targets {
        [one] => one.as_str(),
        _ => "all",
    };
    let ip = arrival.client.to_string();
    let entry = Entry {
        at: arrival.now,
        actor,
        ip: &ip,
        action: new.kind.action(),
        target,
        outcome: Outcome::Started,
        job_id: Some(&id),
        detail: &options,
    };
    let stored = conn
        .transaction(async |_| {
            audit::append(conn, &entry, &Redactor::default()).await?;
            store::insert(conn, &job, new.targets, &busy).await
        })
        .await;
    if let Err(error) = stored {
        // Another request may have won the unique key or a target just now.
        if let Some(id) = store::by_request(conn, new.request_key).await? {
            return Ok(Started::Same(id));
        }
        for target in new.targets {
            if let Some(id) = store::holder(conn, target).await? {
                return Ok(Started::Busy(id));
            }
        }
        return Err(error);
    }
    let launched = laravel::task::background(runner::run(id.clone()));
    settle(conn, &entry, launched).await?;
    Ok(Started::New(id))
}

/// When the run of the job `started` names could not be launched: ends that job, and only that
/// one, and records it as failed.
pub(crate) async fn settle(
    conn: &Connection,
    started: &Entry<'_>,
    launched: laravel::Result<()>,
) -> laravel::Result<()> {
    let Err(error) = launched else {
        return Ok(());
    };
    audit_log::log_failure("job", &error);
    let id = started.job_id.unwrap_or_default();
    let why = "The job could not be started.";
    let failed = Entry {
        outcome: Outcome::Failed,
        detail: why,
        ..*started
    };
    conn.transaction(async |_| {
        store::abandon(conn, id, why, started.at).await?;
        audit::append(conn, &failed, &Redactor::default()).await
    })
    .await?;
    Err(error)
}
