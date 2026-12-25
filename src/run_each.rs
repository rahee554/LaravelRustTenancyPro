//! Run a task once for each tenant, inside that tenant's scope.
//!
//! [`RunEach`] is built from the application's [`TenantJobRuntime`] (its tenant loader, pool
//! budget and database engine, the same ones queued jobs use) and a [`TenantSource`] that lists
//! tenant ids page by page. [`RunEach::run`] then:
//!
//! - loads each tenant, and runs the task with that tenant's connection as the default database
//!   connection (`db::using_connection`, so it is restored whatever the task does);
//! - runs at most [`concurrency`](RunEach::concurrency) tasks at once, and never more than the
//!   pool budget can hold, so it never leases more than that many pools;
//! - reports every tenant it looked at as ok, failed or skipped ([`RunReport`]). An inactive,
//!   suspended or blocked tenant, or one in maintenance, is skipped with that reason;
//! - turns a panic in a task into that tenant's failure;
//! - stops starting tenants after a failure when [`stop_on_failure`](RunEach::stop_on_failure) is
//!   set, or when its [`CancelToken`] is cancelled. Tasks already running are finished, never
//!   dropped half way;
//! - when the tenant list or the maintenance entries cannot be read part way, finishes what runs
//!   and returns a [`RunFailure`] that holds the outcomes so far.
//!
//! Maintenance entries are read once per page of tenants ([`chunk_size`](RunEach::chunk_size)): a
//! tenant put into maintenance after its page was read still runs.
//!
//! The tasks run concurrently on the caller's own task, not on other threads: a task that blocks
//! the thread blocks the others. Work a task spawns with `tokio::spawn` does not inherit the
//! tenant connection. Neither do `context::on_finish` callbacks a task registers: they run when
//! the context ends, on the application's default connection (the central one, or none when
//! tenancy fails closed).
//!
//! **Jobs dispatched by a task.** With [`with_application`](RunEach::with_application) each tenant
//! runs in its own application context that carries its tenant marker, so a job it dispatches runs
//! for that tenant. Without it the tasks share the caller's context, no marker is written, and a
//! tenant job dispatched by a task is refused by the worker (fail closed).
//!
//! `run` refuses to start inside a tenant's request or job, or inside a task of another run (not
//! seen from work that task spawned): going over all tenants is central work. It must run inside the application (a command, a request or `Application::scope`).

use std::sync::Arc;

use crate::maintenance::MaintenanceStore;
use crate::queue::TenantJobRuntime;
use crate::tenant::TenantId;

mod drive;
#[cfg(all(test, feature = "sqlite"))]
pub(crate) mod fixtures;
mod nested;
mod one;
mod registry;
mod report;
mod source;
mod task;

pub(crate) use nested::inside_tenant;
pub(crate) use one::{NoLease, lease as lease_waiting};
pub use registry::{TenantCommand, TenantCommandError, TenantCommands};
pub use report::{
    CancelToken, RunError, RunEvent, RunFailure, RunReport, SkipReason, StopReason, TenantOutcome,
    TenantResult,
};
pub use source::{SqlTenantSource, TenantSource};
pub(crate) use task::clean;
pub use task::{TaskFailure, TenantRun};

/// How many tenant ids are read at a time, unless [`RunEach::chunk_size`] says otherwise.
pub const DEFAULT_CHUNK_SIZE: usize = 100;

type Progress = Box<dyn Fn(&RunEvent) + Send + Sync>;

/// A run over tenants. See the [module documentation](self).
pub struct RunEach {
    runtime: TenantJobRuntime,
    source: Arc<dyn TenantSource>,
    maintenance: Option<Arc<dyn MaintenanceStore>>,
    application: Option<laravel::Application>,
    only: Option<Vec<TenantId>>,
    concurrency: usize,
    chunk_size: usize,
    stop_on_failure: bool,
    cancel: CancelToken,
    progress: Option<Progress>,
}

impl std::fmt::Debug for RunEach {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunEach")
            .field("only", &self.only)
            .field("concurrency", &self.concurrency)
            .field("chunk_size", &self.chunk_size)
            .field("stop_on_failure", &self.stop_on_failure)
            .finish_non_exhaustive()
    }
}

impl RunEach {
    /// A run over every tenant `source` lists, one at a time, continuing after failures. No
    /// maintenance store: see [`with_maintenance`](Self::with_maintenance).
    pub fn new(runtime: TenantJobRuntime, source: Arc<dyn TenantSource>) -> Self {
        Self {
            runtime,
            source,
            maintenance: None,
            application: None,
            only: None,
            concurrency: 1,
            chunk_size: DEFAULT_CHUNK_SIZE,
            stop_on_failure: false,
            cancel: CancelToken::default(),
            progress: None,
        }
    }

    /// Runs only for these tenants, in this order (duplicates count once). One that the loader
    /// does not know refuses the whole run before any task starts. An empty list runs nothing.
    #[must_use]
    pub fn only(mut self, tenants: impl IntoIterator<Item = TenantId>) -> Self {
        let mut ids: Vec<TenantId> = Vec::new();
        for id in tenants {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        self.only = Some(ids);
        self
    }

    /// Skips tenants that are in maintenance, as read from `store` once per page of tenants. A
    /// store that cannot be read ends the run with a [`RunFailure`].
    #[must_use]
    pub fn with_maintenance(mut self, store: Arc<dyn MaintenanceStore>) -> Self {
        self.maintenance = Some(store);
        self
    }

    /// Gives each tenant its own application context carrying its tenant marker.
    #[must_use]
    pub fn with_application(mut self, application: laravel::Application) -> Self {
        self.application = Some(application);
        self
    }

    /// How many tenants may run at once (at least 1; capped by the pool budget).
    #[must_use]
    pub fn concurrency(mut self, limit: usize) -> Self {
        self.concurrency = limit.max(1);
        self
    }

    /// How many tenant ids are read at a time (at least 1).
    #[must_use]
    pub fn chunk_size(mut self, size: usize) -> Self {
        self.chunk_size = size.max(1);
        self
    }

    /// Starts no further tenant after one has failed.
    #[must_use]
    pub fn stop_on_failure(mut self, stop: bool) -> Self {
        self.stop_on_failure = stop;
        self
    }

    /// Starts no further tenant once `token` is cancelled.
    #[must_use]
    pub fn cancel_token(mut self, token: CancelToken) -> Self {
        self.cancel = token;
        self
    }

    /// Calls `progress` when a tenant starts and when it finishes. It must not block.
    #[must_use]
    pub fn on_progress(mut self, progress: impl Fn(&RunEvent) + Send + Sync + 'static) -> Self {
        self.progress = Some(Box::new(progress));
        self
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
