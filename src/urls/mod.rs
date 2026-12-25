//! Tenant URLs, custom domains and the primary domain.
//!
//! - [`DomainManager`] attaches, detaches and makes primary a tenant's domains through the
//!   [`TenantAdmin`](crate::ops::admin::TenantAdmin) port, and clears the caches.
//! - [`DomainRules`] holds what no stored or new domain may be, and decides the redirect of
//!   [`RedirectToPrimaryDomain`](crate::middleware) (feature `laravel`).
//! - `TenantUrls` (feature `laravel`) builds plain, signed and temporary signed links on a named or
//!   the current tenant's host; `ValidateTenantSignature` checks them.
//!
//! **A host never comes from the request.** It comes from the tenant's own rows in the central
//! `domains` table (or, for a tenant with no row, `<id>.<first base domain>`), and is checked again
//! each time it is read. Only the central database is read and written, so this works the same
//! whatever engine (SQLite, MySQL, MariaDB, PostgreSQL) holds the tenant's data. The shipped store,
//! `MysqlTenantAdmin`, keeps the central tables on MySQL or MariaDB.

mod cache;
mod manage;
mod rules;

#[cfg(feature = "laravel")]
mod links;
#[cfg(feature = "laravel")]
mod validate;

pub use crate::ops::admin::{DomainInsert, DomainSet};
pub use cache::DomainCache;
pub use manage::{DomainChange, DomainManager};
pub use rules::{AppUrl, DomainRules, RedirectRequest, UrlError};

#[cfg(feature = "laravel")]
pub use links::{TenantOrigin, TenantUrls};
#[cfg(feature = "laravel")]
pub use validate::ValidateTenantSignature;

#[cfg(all(test, feature = "laravel"))]
pub(crate) mod test_admin;
