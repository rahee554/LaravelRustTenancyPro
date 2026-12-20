//! Worker side of tenant queues: the [`TenantJob`] job middleware (ADR-0004 section 3).
//!
//! Framework facts (laravel-rust 0.3.0, cargo registry source):
//!
//! - A dispatch copies the context's logged and hidden values into the payload
//!   (`laravel-rust-queue-0.3.0/src/queue/payload.rs:89-97`). The worker runs the job inside a
//!   fresh context with those values restored (`payload.rs:140`, `:334-342`), so inside
//!   `Middleware::handle` the marker is readable with `context::get_hidden` and services resolve
//!   with `laravel::resolve` (`laravel-rust-core-0.3.0/src/container/mod.rs:235-249`).
//! - `Job::middleware(&self)` has no service access (`queue/job.rs:42`), so `TenantJob` carries no
//!   state. It takes the tenant id from the marker and its loader and pool budget from the
//!   [`TenantJobRuntime`] service, resolved when the job runs. A job on an application that did
//!   not register the runtime fails; it never runs without a tenant.
//! - The worker builds the job's middleware before each attempt and runs them around `handle`
//!   (`job.rs:372-391`, `middleware.rs:101-109`). They do not wrap `failed` (`middleware.rs:40-43`).
//! - A middleware that skips `next` after `Attempt::fail`, `release` or `delete` ends the attempt
//!   as that outcome (`attempt.rs:122-134`, `payload.rs:236-241`).
//! - `db::using_connection` scopes the default connection to one future
//!   (`laravel-rust-database-0.3.0/src/db.rs:359`, `:612`).
//!
//! Add `TenantJob` to a tenant job with `fn middleware(&self) -> impl IntoMiddleware { TenantJob }`.

mod runtime;

use laravel::context::{Context, get_hidden};
use laravel::db;
use laravel::queue::{Attempt, Middleware, Next};
use laravel::time::ToSpan;

pub use runtime::{TenantJobRuntime, TenantLoader};

use runtime::Denied;

use crate::queue::{JobRefusal, RefusalAction, TenantStamp, tenant_of_queue};

/// The hidden context key that names the tenant a request, command or job runs for. Written by
/// the tenancy middleware at dispatch time and never by application code (ADR-0004 section 1).
pub const TENANT_MARKER: &str = "tenancy_pro.tenant_id";

/// How long a job waits before it is tried again when the pool budget is full.
const BUSY_BACKOFF_SECONDS: i32 = 5;

/// Job middleware that runs a job inside the tenant named by its payload marker.
///
/// The job fails (no retry) when the marker is missing or invalid, when the queue belongs to a
/// different tenant, or when the tenant is unknown or not active, as the runtime's
/// [`JobPolicy`](crate::queue::JobPolicy) says. A full pool budget releases the job to try later,
/// except on `sync`, which drops released jobs, so there it fails.
#[derive(Clone, Copy, Debug, Default)]
pub struct TenantJob;

impl Middleware for TenantJob {
    async fn handle(self, attempt: &Attempt, next: Next) -> laravel::Result<()> {
        let lease = match enter(attempt).await {
            Ok(lease) => lease,
            Err(denied) => {
                deny(attempt, denied);
                return Ok(());
            }
        };
        let connection = lease.connection_name().to_owned();
        let result = db::using_connection(connection, next.run()).await;
        drop(lease);
        result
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

/// Ends the attempt without running the job.
fn deny(attempt: &Attempt, denied: Denied) {
    match denied {
        Denied::Refused(refusal) => match refusal.action() {
            RefusalAction::Fail => attempt.fail(refusal),
            RefusalAction::Discard => attempt.delete(),
        },
        Denied::Busy if attempt.connection() != "sync" => {
            attempt.release(BUSY_BACKOFF_SECONDS.seconds());
        }
        Denied::Busy => attempt.fail(laravel::Error::msg("tenant connections are busy")),
        Denied::Unavailable(message) => attempt.fail(laravel::Error::msg(message)),
    }
}

#[cfg(test)]
mod tests;
