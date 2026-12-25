//! Keep the tenant in work that is not the request handler or the job body itself.
//!
//! | Work | Use |
//! |---|---|
//! | a command, a schedule, a job's `failed` hook, a chain or batch callback | [`within_tenant`] |
//! | a task that goes on after the handler returned | [`spawn`] |
//! | a response body that is made while it is sent | [`stream()`] |
//! | the producer of `Streamed::channel`, or `laravel::task::background` | [`hold()`] and [`HeldTenant::run`] |
//!
//! Each of them carries three things together: the tenant marker (what a dispatched job copies),
//! the tenant's connection as the default connection, and the lease that keeps the tenant's pool
//! open. Without them such work has lost at least one of the three and fails: it gets
//! [`NoTenant`] or a database error, never the central database and never another tenant.
//!
//! # How two tenants stay apart
//!
//! A context's values are shared by everything that runs in it, so one context can carry one
//! tenant only. [`within_tenant`] therefore never changes the caller's context: it runs the work in
//! a new context of the same application, with a copy of the caller's values. There is nothing to
//! put back, whether the work returns, fails, panics or is dropped, and two tenants that run in
//! turn on one thread never see each other's marker. [`spawn`], [`stream()`] and [`HeldTenant::run`] enter the
//! context they were made in each time they are polled, and leave it again before the poll returns.
//!
//! Framework facts (laravel-rust-core 0.5.0, cargo registry source): `Internals::fresh` makes a new
//! context of the same application (`src/context/mod.rs:829`), `values` and `restore_values` copy
//! its values (`:955`, `:964`), and `run_work` runs a future in it and then its `on_finish`
//! callbacks (`:789`). The queue enters a job the same way
//! (`laravel-rust-queue-0.5.0/src/queue/payload.rs:380-396`). `Context::current` captures the
//! default connection that `db::using_connection` set (`context/mod.rs:508-517`), and `scope` and
//! `sync_scope` set it again (`:554-563`, `:855-863`).
//!
//! # Engines
//!
//! [`spawn`], [`stream()`] and [`hold()`] work on every engine: they use the connection the tenant's
//! request or job already has. [`within_tenant`] opens the connection itself, through the
//! registered [`TenantJobRuntime`](crate::queue::TenantJobRuntime), on the engine stored with the
//! tenant: MySQL, MariaDB, SQLite or PostgreSQL, as far as the runtime has that engine.

mod hold;
mod state;
mod stream;
mod within;

pub use hold::{HeldTenant, hold, spawn};
pub use state::{NoTenant, current_tenant, marked_tenant};
pub use stream::{TenantStream, stream};
pub use within::within_tenant;

pub(crate) use hold::lend;
pub(crate) use state::cache_tenant;

#[cfg(test)]
mod tests;
