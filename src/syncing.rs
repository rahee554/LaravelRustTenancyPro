//! Sync chosen central rows into tenant databases, one way: central to tenant.
//!
//! The application registers a [`SyncResource`] (a central table, its key, an allow list of
//! columns and the tenants) in [`SyncResources`] with `app.instance(..)`. Then `tenant:sync`,
//! [`sync`] or a queued [`SyncJob`] copies the rows. There is no way back: a change a tenant makes
//! to its copy is overwritten by the next sync and never reaches the central row.
//!
//! # What it guarantees
//!
//! - One tenant and resource is one transaction on the tenant's database: all of it or nothing.
//!   Tenants are independent, and one that fails does not stop the others.
//! - The central rows are read after the transaction has locked the resource in that tenant, in one
//!   `SELECT`. Two runs for one tenant therefore cannot leave older data over newer data.
//! - Running it again changes nothing that is up to date. A run that was cut off is repeated whole.
//! - It is not immediate: a tenant holds the old values until a sync for it succeeds.
//!
//! The rows the sync inserted are listed in the tenant's own `tenancy_sync_rows` table, written in
//! the same transaction. Only those rows are ever deleted, and only when asked. A row that the
//! tenant already had under a synced key and that differs is a conflict: it is left alone and the
//! tenant is reported as failed, unless the resource [adopts](SyncResource::adopt_existing) it.

mod apply;
mod counts;
mod decide;
mod job;
mod ledger;
mod resource;
mod rows;
mod run;
#[cfg(all(test, feature = "sqlite"))]
mod tests;

pub use counts::{SyncCounts, SyncOptions};
pub use job::SyncJob;
pub use resource::{ColumnType, SyncError, SyncResource, SyncResources};
pub use run::sync;
pub(crate) use run::{execute, prepare};
