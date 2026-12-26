//! Worker side of tenant queues: the [`TenantJob`] job middleware (ADR-0004 section 3).
//!
//! Framework facts (laravel-rust 0.5.0, cargo registry source):
//!
//! - A dispatch copies the context's logged and hidden values into the payload
//!   (`laravel-rust-queue-0.5.0/src/queue/payload.rs:109-117`). The worker runs the job inside a
//!   fresh context with those values restored (`payload.rs:382-396`), so inside
//!   `Middleware::handle` the marker is readable with `context::get_hidden` and services resolve
//!   with `laravel::resolve` (`laravel-rust-core-0.5.0/src/container/mod.rs:235-249`).
//! - `Job::middleware(&self)` has no service access (`queue/job.rs:42`), so `TenantJob` carries no
//!   state. It takes the tenant id from the marker and its loader and pool budget from the
//!   [`TenantJobRuntime`] service, resolved when the job runs. A job on an application that did
//!   not register the runtime fails; it never runs without a tenant.
//! - The worker builds the job's middleware before each attempt and runs them around `handle`
//!   (`job.rs:372-391`, `middleware.rs:101-109`). They do not wrap `failed` (`middleware.rs:40-43`).
//! - A middleware that skips `next` after `Attempt::fail`, `release` or `delete` ends the attempt
//!   as that outcome (`attempt.rs:122-134`, `payload.rs:237-242`).
//! - `db::using_connection` scopes the default connection to one future
//!   (`laravel-rust-database-0.5.0/src/db.rs:361`, `:630`).
//! - A release counts toward the job's `tries` (`attempt.rs:118-121`). The worker counts every
//!   reservation as an attempt (`database.rs:201`), defaults `tries` to 1 (`worker.rs:22`) and
//!   fails a job whose next reservation is past its `tries` before it runs (`worker.rs:439-450`).
//!   A middleware cannot read the job's `tries` (`job.rs:378` is crate-private), so a full budget
//!   is first waited out in process ([`retry::BUSY_WAIT`]), and every release is logged at warn.
//!
//! Add `TenantJob` to a tenant job with `fn middleware(&self) -> impl IntoMiddleware { TenantJob }`,
//! and give the job `tries` of at least 5 (or a `retry_for`): see [`TenantJob`].

mod retry;
mod runtime;

use std::sync::Arc;

use laravel::context::{Context, get_hidden};
use laravel::db;
use laravel::queue::{Attempt, Middleware, Next};

pub(crate) use runtime::Denied;
pub use runtime::{TenantJobRuntime, TenantLoader};

use retry::retry_later;

use crate::queue::{JobRefusal, RefusalAction, TenantStamp, tenant_of_queue};
use crate::tenancy::lend;

/// The hidden context key that names the tenant a request, command or job runs for. Written by
/// the tenancy middleware at dispatch time and never by application code (ADR-0004 section 1).
pub const TENANT_MARKER: &str = "tenancy_pro.tenant_id";

/// Job middleware that runs a job inside the tenant named by its payload marker.
///
/// The job fails (no retry) when the marker is missing or invalid, when the queue belongs to a
/// different tenant, or when the tenant is unknown or not active, as the runtime's
/// [`JobPolicy`](crate::queue::JobPolicy) says.
///
/// Two failures are temporary and are retried instead:
///
/// - A full pool budget is waited out in process for up to two seconds (polling with jittered
///   backoff), so a short burst costs no try. If it is still full, the job is released.
/// - A failed tenant lookup ([`JobRefusal::LookupFailed`], for example a short central database
///   outage) releases the job.
///
/// A release waits 2.5 to 5 seconds after the first attempt, doubling per attempt up to 30 to 60
/// seconds (random within each range, so released jobs do not return together). The framework
/// counts each release as an attempt, and its default is one try, so **give every tenant job
/// `#[job(tries = 5)]` or more, or a `retry_for`**; with one try a released job fails when it
/// comes back. On the `sync` connection, which drops released jobs, both failures fail the job
/// at once.
#[derive(Clone, Copy, Debug, Default)]
pub struct TenantJob;

impl Middleware for TenantJob {
    async fn handle(self, attempt: &Attempt, next: Next) -> laravel::Result<()> {
        let lease = match enter_waiting(attempt).await {
            Ok(lease) => Arc::new(lease),
            Err(denied) => {
                deny(attempt, denied);
                return Ok(());
            }
        };
        lend(&lease);
        let connection = lease.connection_name().to_owned();
        let result = db::using_connection(connection, next.run()).await;
        drop(lease);
        result
    }
}

/// [`enter`], waiting out a full pool budget for up to [`retry::BUSY_WAIT`] before giving up.
/// Not on `sync`: there the job runs inside a request or command that may hold a lease itself,
/// so it fails at once rather than hold that lease while it waits.
async fn enter_waiting(attempt: &Attempt) -> Result<crate::pool::PoolLease, Denied> {
    if attempt.connection() == "sync" {
        return enter(attempt).await;
    }
    let mut waits = retry::BusyWaits::start();
    loop {
        match enter(attempt).await {
            // Each try reads the tenant again.
            Err(denied @ (Denied::Busy | Denied::Outdated)) => match waits.next_pause() {
                Some(pause) => laravel::task::sleep(pause).await,
                None => return Err(denied),
            },
            entered => return entered,
        }
    }
}

/// Reads the marker and leases the tenant's pool.
async fn enter(attempt: &Attempt) -> Result<crate::pool::PoolLease, Denied> {
    let stamp = marker().map_err(Denied::Refused)?;
    if tenant_of_queue(attempt.queue()).is_some_and(|queue_tenant| queue_tenant != *stamp.id()) {
        return Err(Denied::Refused(JobRefusal::QueueMismatch));
    }
    let runtime = laravel::resolve::<TenantJobRuntime>()
        .await
        .map_err(|_| Denied::Unavailable("the tenant job runtime is not registered"))?;
    runtime.lease(&stamp).await
}

/// The stamp from the restored hidden context. `Context::current` is checked first, because
/// `get_hidden` panics outside the application.
fn marker() -> Result<TenantStamp, JobRefusal> {
    if Context::current().is_none() {
        return Err(JobRefusal::MissingTenant);
    }
    let raw = get_hidden::<String>(TENANT_MARKER);
    TenantStamp::from_payload(raw.as_deref())
}

/// Fixed text for a job that found the pool budget full.
const BUSY: &str = "tenant connections are busy";

/// Fixed text for a job whose tenant kept moving to another database while its record was read.
pub(crate) const OUTDATED: &str = "the tenant has just moved to another database; try again";

/// Ends the attempt without running the job. Temporary failures (a full budget, a failed lookup)
/// release the job; on `sync`, which drops released jobs, they fail it.
fn deny(attempt: &Attempt, denied: Denied) {
    match denied {
        Denied::Refused(refusal) if refusal.is_retryable() => {
            if !retry_later(attempt, "tenant lookup failed") {
                attempt.fail(refusal);
            }
        }
        Denied::Refused(refusal) => match refusal.action() {
            RefusalAction::Fail => attempt.fail(refusal),
            RefusalAction::Discard => attempt.delete(),
        },
        Denied::Busy | Denied::Outdated => {
            let message = if matches!(denied, Denied::Busy) {
                BUSY
            } else {
                OUTDATED
            };
            if !retry_later(attempt, message) {
                attempt.fail(laravel::Error::msg(message));
            }
        }
        Denied::Unavailable(message) => attempt.fail(laravel::Error::msg(message)),
    }
}

#[cfg(test)]
mod engine_tests;
#[cfg(all(test, feature = "sqlite"))]
mod moving_tests;
#[cfg(test)]
mod retry_tests;
#[cfg(all(test, feature = "sqlite"))]
mod sqlite_tests;
#[cfg(test)]
mod tests;
