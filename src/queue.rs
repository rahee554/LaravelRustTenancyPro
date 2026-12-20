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
//! (`laravel-rust-queue-0.3.0/src/queue/dispatch.rs:85`); `TenantJob` then also checks that the
//! queue and the marker name the same tenant.

#[cfg(feature = "laravel")]
mod dispatch;
mod tenant_job;
#[cfg(feature = "laravel")]
mod worker;

#[cfg(feature = "laravel")]
pub use dispatch::stamp_dispatch;
pub use tenant_job::{
    JobPolicy, JobRefusal, RefusalAction, TenantStamp, restore_tenant, run_in_tenant,
};
#[cfg(feature = "laravel")]
pub use worker::{TENANT_MARKER, TenantJob, TenantJobRuntime, TenantLoader};

use crate::scope::TenantScope;
use crate::tenant::TenantId;

/// Prefix of every tenant queue name.
const QUEUE_PREFIX: &str = "tenant-";

/// The queue a tenant's jobs join: `tenant-<id>`. A tenant id is `[a-z0-9][a-z0-9_-]{0,63}`, so
/// the name is a safe queue name and two tenants never share one.
pub fn tenant_queue_name(scope: &TenantScope) -> String {
    format!("{QUEUE_PREFIX}{}", scope.tenant_id().as_str())
}

/// The tenant a queue name belongs to, or `None` for a central or malformed queue name. Lets a
/// worker check that a job it popped from `tenant-a` carries tenant `a`.
pub fn tenant_of_queue(queue: &str) -> Option<TenantId> {
    TenantId::new(queue.strip_prefix(QUEUE_PREFIX)?).ok()
}

#[cfg(test)]
mod tests;
