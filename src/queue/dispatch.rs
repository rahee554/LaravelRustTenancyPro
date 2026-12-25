//! Dispatch side of tenant queues: the tenant marker a job payload carries, and per-tenant
//! unique and debounce ids.
//!
//! A dispatch copies the context's hidden values into the payload
//! (`laravel-rust-queue-0.5.0/src/queue/payload.rs:109-117`), and the worker restores them before
//! `TenantJob` reads the marker. `laravel::context::add_hidden` writes a hidden value into the
//! current context (`laravel-rust-core-0.5.0/src/context/values.rs:65`).

use laravel::context::{Context, add_hidden, get_hidden};

use super::{TENANT_MARKER, TenantStamp};
use crate::middleware::TenantContext;

/// Writes the request tenant's id into the hidden context as [`TENANT_MARKER`], so any job
/// dispatched afterwards from this context carries it in its payload. Call it in the request
/// scope, before dispatching. Application code never writes the marker itself.
///
/// Panics outside the application, as `add_hidden` does.
pub fn stamp_dispatch(context: &TenantContext) {
    add_hidden(TENANT_MARKER, TenantStamp::from_context(context).as_str());
}

/// `id` scoped to the tenant of the dispatching context, for a job's `unique_id` or
/// `debounce_id`: `tenant:<tenant>:<id>`, or `central:<id>` without a valid [`TENANT_MARKER`].
///
/// The framework computes those ids once, when the dispatch encodes the job
/// (`laravel-rust-queue-0.5.0/src/queue/chain.rs:62-70`), and the worker releases the lock under
/// the id stored in the payload (`payload.rs:132-138`), so the worker's context is not consulted.
///
/// The marker must be set before the job is dispatched, or before its chain is built. A tenant
/// request has it; a command or [`run_in_tenant`](super::run_in_tenant) body does not until it
/// calls [`stamp_dispatch`], and shares the `central:` ids until then.
pub fn tenant_unique_id(id: &str) -> String {
    let raw = Context::current().and_then(|_| get_hidden::<String>(TENANT_MARKER));
    scoped_id(TenantStamp::from_payload(raw.as_deref()).ok().as_ref(), id)
}

/// A tenant id has no `:` and the two prefixes differ, so no two scopes can produce one text.
fn scoped_id(tenant: Option<&TenantStamp>, id: &str) -> String {
    match tenant {
        Some(tenant) => format!("tenant:{}:{id}", tenant.as_str()),
        None => format!("central:{id}"),
    }
}

#[cfg(test)]
mod tests;
