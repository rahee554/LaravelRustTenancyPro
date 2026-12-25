//! Tenant-scoped queues (spec: queues).
//!
//! A job dispatched from a tenant request carries the tenant id in its payload
//! ([`TenantStamp`]) and joins a queue named after the tenant ([`tenant_queue_name`]). The worker
//! restores the tenant before the job body runs ([`run_in_tenant`]) and refuses a job whose
//! tenant is missing, unknown or not servable, as [`JobPolicy`] says. A job that cannot name its
//! tenant fails closed: it never runs without a tenant context.
//!
//! The decisions in `tenant_job` are framework-free. With the `laravel` feature, [`TenantJob`] is
//! the worker wiring: it reads the hidden context marker the dispatch copied into the payload,
//! restores the tenant through a [`TenantJobRuntime`] service and runs the job on the tenant's
//! connection. Optionally dispatch with `queue::dispatch(job).on_queue(tenant_queue_name(&scope))`
//! (`laravel-rust-queue-0.5.0/src/queue/dispatch.rs:89`); `TenantJob` then also checks that the
//! queue and the marker name the same tenant.
//!
//! # Unique and debounced tenant jobs
//!
//! The framework keys a unique lock by job name and `unique_id` only
//! (`laravel-rust-queue-0.5.0/src/queue/payload.rs:30-32`), and a debounce record by job name and
//! `debounce_id` only (`debounce.rs:16-22`), both in the default cache store with no tenant. Both
//! ids are empty by default. One tenant's dispatch then suppresses another's: a unique job is
//! skipped (the dispatch returns `None`), and an earlier debounced job is deleted unrun. The crate
//! cannot change the key for a job, so every tenant job that sets `unique`, `unique_for` or
//! `debounce_for` must build that id with `tenant_unique_id` (feature `laravel`):
//!
//! ```ignore
//! #[job(unique_for = 1.hours())]
//! impl RebuildReport {
//!     fn unique_id(&self) -> String {
//!         tenant_unique_id(&self.report_id.to_string())
//!     }
//!     // `handle` and the `TenantJob` middleware as for any tenant job.
//! }
//! ```

#[cfg(feature = "laravel")]
mod dispatch;
mod tenant_job;
#[cfg(feature = "laravel")]
mod worker;

#[cfg(feature = "laravel")]
pub use dispatch::{stamp_dispatch, tenant_unique_id};
pub use tenant_job::{JobPolicy, JobRefusal, RefusalAction, TenantStamp, run_in_tenant};
// Crate-private: a caller outside the crate reaches a context only through `run_in_tenant` or the
// framework request path, so it cannot pass an arbitrary loader to mint one without a job body.
pub(crate) use tenant_job::restore_tenant;
#[cfg(feature = "laravel")]
pub(crate) use worker::{Denied, OUTDATED};
#[cfg(feature = "laravel")]
pub use worker::{TENANT_MARKER, TenantJob, TenantJobRuntime, TenantLoader};

use crate::scope::TenantScope;
use crate::tenant::TenantId;

/// Prefix of every tenant queue name.
const QUEUE_PREFIX: &str = "tenant-";

/// The queue a tenant's jobs join: `tenant-<id>`. A tenant id is `[a-z0-9][a-z0-9_-]{0,63}`, so
/// the name is a safe queue name and two tenants never share one.
pub fn tenant_queue_name(scope: &TenantScope) -> String {
    queue_name_of(scope.tenant_id())
}

/// The queue name of a tenant id, for code that holds a validated stamp instead of a scope.
pub(crate) fn queue_name_of(id: &TenantId) -> String {
    format!("{QUEUE_PREFIX}{}", id.as_str())
}

/// The tenant a queue name belongs to, or `None` for a central or malformed queue name. Lets a
/// worker check that a job it popped from `tenant-a` carries tenant `a`.
pub fn tenant_of_queue(queue: &str) -> Option<TenantId> {
    TenantId::new(queue.strip_prefix(QUEUE_PREFIX)?).ok()
}

#[cfg(test)]
mod tests;
