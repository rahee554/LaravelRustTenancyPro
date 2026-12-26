//! Which tenant a database belongs to, written in the database itself.
//!
//! The central `tenants` table says where a tenant's database is. When that record is wrong (a
//! hand-edited row, a central backup from before a move, two central databases on one server), a
//! tenant would be served another tenant's data. A **mark**, one row in the table [`MARK_TABLE`] of
//! the tenant's database, holds the id of the tenant the database belongs to.
//!
//! | `TENANCY_PRO_DATABASE_IDENTITY` | A request, job, seeder or command of tenant A |
//! |---|---|
//! | `false` (default) | is not checked |
//! | `true` | runs only on a database marked for A. No mark, or the mark of another tenant, refuses it |
//!
//! - The check is one small query for each connection pool a process opens, before its first use,
//!   and not one for each request. A pool that stays open is not asked again.
//! - `tenant:create` marks the databases it makes, and a restore puts the mark back, with the
//!   setting on or off. `tenant:mark` marks the databases of tenants that were there before.
//! - `tenant:drop`, `tenant:migrate-fresh`, `tenant:backup` and `tenant:restore` refuse a database
//!   with another tenant's mark even while the setting is off.
//! - `tenant:restore --force` with a backup of another tenant marks the database for the tenant it
//!   is restored to. It does not go over a database that is marked as another tenant's.
//! - A restore that was cut off leaves "not finished" instead of a mark (`restoring`): nothing uses
//!   the database, with the setting on, until a restore of the same tenant is complete.
//! - The mark protects against wrong records, not against an attacker: the tenant's own login can
//!   usually write to its database. Tenants without a database of their own (ADR-0014) have none.
//!
//! Code that makes or copies a tenant's database itself (a conversion to another engine, an
//! application's own `TenantAdmin`) leaves the table [`MARK_TABLE`] out of the copy and calls
//! [`write_mark`] on the new database; [`check_mark`] proves it.

use std::fmt;

use crate::tenant::TenantId;

#[cfg(feature = "laravel")]
pub(crate) mod admission;
#[cfg(feature = "laravel")]
mod mark;
pub(crate) mod restoring;

#[cfg(feature = "laravel")]
pub(crate) use mark::act;
#[cfg(feature = "laravel")]
pub use mark::{check_mark, read_mark, write_mark};

/// The table that holds the mark, in every tenant database.
pub const MARK_TABLE: &str = "tenancy_identity";

/// What a database says about the tenant it was looked at for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MarkState {
    /// It has no mark.
    Missing,
    /// It is marked for this tenant.
    Own,
    /// It is marked for another tenant. `None`: the mark is not a tenant id.
    Other(Option<TenantId>),
    /// It is this tenant's, but a restore of it did not finish: the data can be incomplete.
    Unfinished,
    /// There is no database to ask: a SQLite file that is not there or that SQLite cannot read.
    NoDatabase,
    /// Not known: the backend does not handle marks, or the tenant has no database of its own.
    Unsupported,
}

/// What a backend does with a tenant's mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkAction {
    /// Only read it.
    Read,
    /// Write it when there is none. Another tenant's mark stays as it is.
    Write,
}

/// Why a database is not used for a tenant. The text holds no address, name or driver message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdentityError {
    /// It has no mark.
    Missing,
    /// It has the mark of another tenant, or one that is no tenant id.
    OtherTenant,
    /// A restore of this tenant did not finish.
    Unfinished,
    /// The database did not answer, or refused the question.
    Unavailable,
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => {
                "the database does not say which tenant it belongs to; if it is this tenant's, run \
                 `tenant:mark`"
            }
            Self::OtherTenant => "the database is marked as another tenant's",
            Self::Unfinished => {
                "a restore of this tenant did not finish, so its data can be incomplete; run \
                 `tenant:restore` again, or on PostgreSQL go back to the earlier data with \
                 `tenant:restore --put-back`"
            }
            Self::Unavailable => "the database did not say which tenant it belongs to",
        })
    }
}

impl std::error::Error for IdentityError {}

/// What the row with the lowest id of [`MARK_TABLE`] says about `tenant`.
#[cfg(any(feature = "laravel", feature = "sqlite"))]
pub(crate) fn state_of(row: Option<(i64, String)>, tenant: &TenantId) -> MarkState {
    match row {
        None => MarkState::Missing,
        Some((_, owner)) if owner != tenant.as_str() => MarkState::Other(TenantId::new(owner).ok()),
        Some((restoring::UNFINISHED, _)) => MarkState::Unfinished,
        Some(_) => MarkState::Own,
    }
}

/// Why a tenant's connection is not used now. The cause is in the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "laravel"), allow(dead_code))]
pub(crate) enum Refusal {
    /// It must not be used. Trying again does not help.
    Refused,
    /// What had to be asked did not answer. Trying again may help.
    Unavailable,
}

/// Whether tenant databases must carry their tenant's mark. `false` outside an application, where
/// no tenant connection can be opened either.
#[cfg(feature = "laravel")]
pub(crate) fn required() -> bool {
    laravel::context::Context::current().is_some()
        && laravel::config()
            .get::<crate::config::TenancyConfig>()
            .is_some_and(|config| config.database_identity)
}

/// Whether tenant databases must carry their tenant's mark: never without the framework.
#[cfg(not(feature = "laravel"))]
pub(crate) fn required() -> bool {
    false
}

#[cfg(all(test, feature = "admin-console", feature = "sqlite"))]
mod tests;
