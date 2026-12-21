//! Dispatch side of tenant queues: writes the tenant marker a job payload carries.
//!
//! A dispatch copies the context's hidden values into the payload
//! (`laravel-rust-queue-0.4.0/src/queue/payload.rs:108-116`), and the worker restores them before
//! `TenantJob` reads the marker. `laravel::context::add_hidden` writes a hidden value into the
//! current context (`laravel-rust-core-0.4.0/src/context/values.rs:60`).

use laravel::context::add_hidden;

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
