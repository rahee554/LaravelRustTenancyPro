//! Per-request tenant connection routing (spec section 8).
//!
//! An earlier step (the resolver) puts a [`TenantContext`] into the request extensions. The
//! [`TenantConnection`] middleware (feature `laravel`) then:
//!
//! 1. refuses the request when there is no tenant context, or the tenant is not servable. It never
//!    falls back to the central (application default) connection;
//! 2. leases the tenant's pool from the shared [`PoolBudget`](crate::pool::PoolBudget), registering the `tenant:<id>`
//!    connection if needed, and refuses the request when the budget is exhausted;
//! 3. runs the rest of the stack inside `laravel::db::using_connection("tenant:<id>", ..)`, so every
//!    query that uses the default connection goes to the tenant's database, and keeps the lease
//!    until that future finishes or is dropped.
//!
//! Framework facts this relies on (laravel-rust 0.5.0, verified in the cargo registry source):
//!
//! - `laravel::db::using_connection` (`laravel-rust-database-0.5.0/src/db.rs:630`, re-exported in
//!   `laravel-rust-0.5.0/src/db/mod.rs:57`) calls `DatabaseManager::using_connection` (`db.rs:361`),
//!   which calls `defaults::using` (`laravel-rust-core-0.5.0/src/db/defaults.rs:30-41`). That wraps
//!   the future in `CURRENT.scope(..)` of a `tokio::task_local!` (`defaults.rs:8-10`, `:43-45`):
//!   the override holds only while the future is polled and ends with it. The application default
//!   is not changed; `default_connection_name` reads the task-local first (`db.rs:321-323`).
//! - An unknown connection name is an error, not a fallback (`db.rs:387-398`, "isn't defined").
//! - A raw `tokio::spawn` task has no scope: it runs on the application default connection
//!   (`Context::current` is `None` there, `laravel-rust-core-0.5.0/src/context/mod.rs:506-517`, and
//!   `defaults::name` finds no override, `db/defaults.rs:16-28`). That default is the unregistered
//!   sentinel of `crate::database::fail_closed`, so its queries fail; only
//!   `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true` makes it the central database.
//!   Start tenant work with [`tenancy::spawn`](crate::tenancy::spawn).
//! - `laravel::task::spawn` captures the override (`context/mod.rs:513`, restored at `:558`;
//!   `laravel-rust-0.5.0/docs/database.md:1021`) but does not hold the lease, so its pool may be
//!   evicted after the request ends; its queries then fail ("isn't defined"). They do not reach
//!   another tenant or the central database. `tenancy::spawn` holds the lease too.
//! - A streamed body is polled after this middleware returned, in the kernel's context, which has
//!   no override (`laravel-rust-0.5.0/src/foundation/kernel.rs`, `InContext::wrap`). A query built in
//!   the handler, such as `cursor()` or `chunk()`, already holds the tenant's connection, and the
//!   producer of `Streamed::channel` or `EventStream::channel` captures the override. A query first
//!   built inside a lazy stream (`try_stream!`) runs on the application default connection, as in a
//!   raw spawned task. No streamed body holds the lease. [`tenancy::stream`](crate::tenancy::stream())
//!   gives a body all three for its whole life, and [`tenancy::hold`](crate::tenancy::hold()) a producer.
//!
//! **Not scoped to a tenant.** The framework's `Throttle` counts guests by network and users by
//! type and id, and `Auth::attempt(..).throttle(..)` counts by login and network, all in the default
//! cache store and without the tenant
//! (`laravel-rust-http-0.5.0/src/http/middleware/throttle.rs:184-213`, `src/auth/guard.rs:1125`).
//! Unless that store is itself per tenant, as with `CACHE_STORE=tenant` (see [`cache`](crate::cache)), two tenants share these counters, and a successful
//! sign-in on one tenant clears the login counter of the other (`guard.rs:1173`). On tenant routes
//! use `TenantThrottle` instead of `Throttle`, and `laravel::rate_limit` with `tenant_login_key`
//! instead of `.throttle(..)` (both feature `laravel`).

mod context;
mod not_found;
mod routing;

#[cfg(feature = "laravel")]
mod engine;
#[cfg(feature = "laravel")]
mod engines;
#[cfg(feature = "laravel")]
mod layer;
#[cfg(feature = "laravel")]
mod login_limit;
#[cfg(feature = "laravel")]
mod maintenance;
#[cfg(feature = "laravel")]
mod outdated;
#[cfg(feature = "laravel")]
mod primary_domain;
#[cfg(feature = "laravel")]
mod resolution;
#[cfg(feature = "laravel")]
mod settings;
#[cfg(feature = "laravel")]
mod suspension;
#[cfg(feature = "laravel")]
mod throttle;
#[cfg(feature = "laravel")]
mod unavailable;

pub use context::TenantContext;
#[cfg(feature = "laravel")]
pub use engine::TenantEngine;
#[cfg(feature = "laravel")]
pub(crate) use engines::registered_engines;
#[cfg(feature = "laravel")]
pub use engines::{EngineError, TenantEngines};
#[cfg(feature = "laravel")]
pub use layer::TenantConnection;
#[cfg(feature = "laravel")]
pub use login_limit::tenant_login_key;
#[cfg(feature = "laravel")]
pub use maintenance::{
    CentralMaintenance, MaintenancePage, MaintenanceVisit, maintenance_response,
};
#[cfg(feature = "laravel")]
pub(crate) use maintenance::{MaintenanceFront, MaintenanceGuard};
#[cfg(feature = "laravel")]
pub use not_found::not_found;
pub use not_found::{NOT_FOUND_BODY, NOT_FOUND_CONTENT_TYPE, NOT_FOUND_HEADERS, NOT_FOUND_STATUS};
#[cfg(feature = "postgres")]
pub(crate) use outdated::forget_outdated;
#[cfg(feature = "laravel")]
pub use primary_domain::RedirectToPrimaryDomain;
#[cfg(feature = "laravel")]
pub use resolution::{
    InitializeTenancy, ResolveRequestError, request_parts, resolve_cached, resolve_request,
};
#[cfg(feature = "laravel")]
pub(crate) use resolution::{ResolverParts, request_host};
#[cfg(feature = "laravel")]
pub(crate) use routing::admit_shared;
pub use routing::{RoutingError, route};
#[cfg(feature = "mysql")]
pub(crate) use settings::as_mariadb;
#[cfg(feature = "laravel")]
pub use settings::{ConnectionSettings, HostError};
#[cfg(feature = "laravel")]
pub use suspension::SuspensionNotice;
#[cfg(feature = "laravel")]
pub use throttle::TenantThrottle;

#[cfg(all(test, feature = "laravel"))]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
