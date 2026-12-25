//! Pre-created databases: empty, migrated databases made ahead of time, so `tenant:create` does not
//! wait for one (commands `tenant:pending-*`).
//!
//! A pre-created database is **not a tenant**. It has no `tenants` row and no domain, only a record
//! in the central table `tenant_pending_databases`. So it never resolves and is never in
//! `tenant:list`, an `--all` run, a queue job or a backup.
//!
//! One rule makes it safe: **a database with a record here has never served a tenant.** It is made
//! by `CREATE DATABASE`, never taken back from a tenant, and its record is removed before the
//! tenant that claimed it can be finished, so before it can be activated.
//!
//! `building` (being made) -> `ready` -> `claimed` (by one tenant id) -> no record. `removing` is a
//! record that `tenant:pending-clear` has taken; a create can no longer use it.
//!
//! The logic is framework-independent. It uses two ports: [`PendingStore`] (the records) and
//! [`PendingEngine`] (the databases). The crate ships both for MySQL and MariaDB
//! (`MysqlTenancy` registers them as a [`PendingPool`]); PostgreSQL and SQLite are refused.

mod admin;
mod claim;
#[cfg(feature = "laravel")]
mod store;
mod upkeep;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use crate::backend::{BackendResult, BoxFuture};
use crate::tenant::{DatabaseName, TenantId};

#[cfg(feature = "laravel")]
pub(crate) use claim::create_tenant_pooled_reported;
pub use claim::{CreateRequest, Created, create_tenant_pooled, default_database_name};
#[cfg(feature = "laravel")]
pub use store::{PENDING_TABLE, SqlPendingStore};
pub use upkeep::{ClearReport, FillReport, MigrateReport, clear, fill, list_lines, migrate};

/// Where a pre-created database is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingState {
    /// Being created and migrated, or left so by a run that stopped.
    Building,
    /// Empty, migrated and free.
    Ready,
    /// Taken by one `tenant:create` that has not finished.
    Claimed,
    /// Taken by `tenant:pending-clear`.
    Removing,
}

impl PendingState {
    /// The text stored in the central table.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Building => "building",
            Self::Ready => "ready",
            Self::Claimed => "claimed",
            Self::Removing => "removing",
        }
    }

    /// The state for a stored text; `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Building, Self::Ready, Self::Claimed, Self::Removing]
            .into_iter()
            .find(|state| state.as_str() == text)
    }
}

/// One record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDatabase {
    /// The database name.
    pub name: DatabaseName,
    /// Its state.
    pub state: PendingState,
    /// The migrations it had when it was last migrated.
    pub migrations: Vec<String>,
    /// The tenant id that claimed it.
    pub claimed_by: Option<TenantId>,
}

/// The records, in the central database. Every change is one conditional write, so of two callers
/// only one succeeds.
pub trait PendingStore: Send + Sync {
    /// Every record.
    fn list(&self) -> BoxFuture<'_, BackendResult<Vec<PendingDatabase>>>;

    /// Adds a `building` record. A name that has one is an error.
    fn insert<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>>;

    /// Makes a record in state `from` `ready` with `migrations`. `false`: it is no longer in `from`.
    fn publish<'a>(
        &'a self,
        name: &'a DatabaseName,
        from: PendingState,
        migrations: &'a [String],
    ) -> BoxFuture<'a, BackendResult<bool>>;

    /// `ready` to `claimed` by `id`. `false`: someone else was first, or `id` holds another one.
    fn claim<'a>(
        &'a self,
        name: &'a DatabaseName,
        id: &'a TenantId,
    ) -> BoxFuture<'a, BackendResult<bool>>;

    /// `claimed` by `id` back to `ready`. `false`: `id` no longer holds it.
    fn release<'a>(
        &'a self,
        name: &'a DatabaseName,
        id: &'a TenantId,
    ) -> BoxFuture<'a, BackendResult<bool>>;

    /// Changes the state from `from` to `to`, keeping the rest. `false`: it was not in `from`.
    fn set_state<'a>(
        &'a self,
        name: &'a DatabaseName,
        from: PendingState,
        to: PendingState,
    ) -> BoxFuture<'a, BackendResult<bool>>;

    /// Removes the record. Succeeds when there is none.
    fn delete<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>>;

    /// Whether a `tenants` row names this database: `None` for no row, `Some(true)` for a row whose
    /// create has not finished.
    fn tenant_naming<'a>(
        &'a self,
        name: &'a DatabaseName,
    ) -> BoxFuture<'a, BackendResult<Option<bool>>>;
}

/// The databases of one engine.
pub trait PendingEngine: Send + Sync {
    /// Why this engine or configuration cannot pre-create databases, naming it. `None`: it can.
    fn refusal(&self) -> Option<String>;

    /// Whether a new tenant, placed on no particular server, is on the engine these databases are
    /// made on. `false`: `tenant:create` makes its database the normal way.
    fn matches_new_tenant(&self) -> BoxFuture<'_, BackendResult<bool>> {
        Box::pin(async { Ok(true) })
    }

    /// A new, random database name.
    fn new_name(&self) -> BackendResult<DatabaseName>;

    /// The migrations a new tenant's database has now (the core module's), in run order.
    fn migrations(&self) -> BoxFuture<'_, BackendResult<Vec<String>>>;

    /// Creates an empty database. An existing one is an error.
    fn create<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>>;

    /// Whether the database exists.
    fn exists<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<bool>>;

    /// Runs the pending migrations of a new tenant on the database.
    fn migrate<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>>;

    /// Drops the database. Succeeds when it is already gone.
    fn drop_database<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>>;
}

/// The two ports together. Register it with `Registrar::instance`.
#[derive(Clone)]
pub struct PendingPool {
    pub(crate) store: Arc<dyn PendingStore>,
    pub(crate) engine: Arc<dyn PendingEngine>,
}

impl PendingPool {
    /// A pool over `store` and `engine`.
    pub fn new(store: Arc<dyn PendingStore>, engine: Arc<dyn PendingEngine>) -> Self {
        Self { store, engine }
    }
}
