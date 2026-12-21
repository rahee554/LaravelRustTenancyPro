//! Per-request tenant connection routing (spec section 8).
//!
//! An earlier step (the resolver) puts a [`TenantContext`] into the request extensions. The
//! [`TenantConnection`] middleware (feature `laravel`) then:
//!
//! 1. refuses the request when there is no tenant context, or the tenant is not servable. It never
//!    falls back to the central (application default) connection;
//! 2. leases the tenant's pool from the shared [`PoolBudget`], registering the `tenant:<id>`
//!    connection if needed, and refuses the request when the budget is exhausted;
//! 3. runs the rest of the stack inside `laravel::db::using_connection("tenant:<id>", ..)`, so every
//!    query that uses the default connection goes to the tenant's database, and keeps the lease
//!    until that future finishes or is dropped.
//!
//! Framework facts this relies on (laravel-rust 0.3.0, verified in the cargo registry source):
//!
//! - `laravel::db::using_connection` (`laravel-rust-database-0.3.0/src/db.rs:612`, re-exported in
//!   `laravel-rust-0.3.0/src/db/mod.rs:56`) calls `DatabaseManager::using_connection` (`db.rs:359`),
//!   which calls `defaults::using` (`laravel-rust-core-0.3.0/src/db/defaults.rs:30-41`). That wraps
//!   the future in `CURRENT.scope(..)` of a `tokio::task_local!` (`defaults.rs:8-10`, `:43-45`):
//!   the override holds only while the future is polled and ends with it. The application default
//!   is not changed; `default_connection_name` reads the task-local first (`db.rs:319-321`).
//! - An unknown connection name is an error, not a fallback (`db.rs:385-397`, "isn't defined").
//! - A raw `tokio::spawn` task has no scope: it runs on the application default connection, which
//!   is the central database (`Context::current` is `None` there, `laravel-rust-core-0.3.0/src/
//!   context/mod.rs:436-437`, and `defaults::name` finds no override, `db/defaults.rs:21-33`).
//!   Tenant work in a spawned task must use `laravel::task::spawn`, which captures the override
//!   (`context/mod.rs:443`, restored at `:486`; `laravel-rust-0.3.0/docs/database.md:923`), or
//!   wrap the future in `db::using_connection(lease.connection_name(), ..)` itself.
//! - Even with `task::spawn`, the spawned task does not hold the lease, so its pool may be
//!   evicted after the request ends; its queries then fail ("isn't defined"). They do not reach
//!   another tenant or the central database.

mod context;
mod not_found;
mod routing;

#[cfg(feature = "laravel")]
mod engine;
#[cfg(feature = "laravel")]
mod layer;
#[cfg(feature = "laravel")]
mod maintenance;
#[cfg(feature = "laravel")]
mod resolution;
#[cfg(feature = "laravel")]
mod settings;
#[cfg(feature = "laravel")]
mod unavailable;

pub use context::TenantContext;
#[cfg(feature = "laravel")]
pub use engine::TenantEngine;
#[cfg(feature = "laravel")]
pub use layer::TenantConnection;
#[cfg(feature = "laravel")]
pub use maintenance::{CentralMaintenance, maintenance_response};
#[cfg(feature = "laravel")]
pub use not_found::not_found;
pub use not_found::{NOT_FOUND_BODY, NOT_FOUND_CONTENT_TYPE, NOT_FOUND_HEADERS, NOT_FOUND_STATUS};
#[cfg(feature = "laravel")]
pub use resolution::{
    InitializeTenancy, ResolveRequestError, request_parts, resolve_cached, resolve_request,
};
pub use routing::{RoutingError, route};
#[cfg(feature = "laravel")]
pub use settings::{ConnectionSettings, HostError};

#[cfg(all(test, feature = "laravel"))]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
