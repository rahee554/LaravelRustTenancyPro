//! SQLite tenant databases: one file per tenant database, confined to one directory.
//!
//! Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/database/sqlite.rs
//!
//! The database `tenant_acme` of tenant `acme` is the file `acme/database/tenant_acme.sqlite` in
//! `storage/tenants` ([`SqliteDirectory::new`], [`crate::tenant_folder`]), or
//! `tenant_acme.sqlite` in one directory of its own choice ([`SqliteDirectory::flat`]). The name is a [`DatabaseName`](crate::tenant::DatabaseName), so it has already passed
//! the crate's identifier allow-list (`[A-Za-z0-9_]{1,64}`, see [`crate::identifiers`]).
//!
//! - [`SqliteDirectory`] canonicalises the directory and refuses a relative path or a non-directory.
//! - [`TenantFile`] builds the file path and refuses any existing entry that is not a plain file
//!   with one hard link, living at that exact path, and a tenant folder that is a link.
//! - [`main_file_matches`] checks that an open connection's `main` database is that file.
//!
//! Errors never carry a path or a password: [`SqliteError`] holds only a fixed message or an
//! [`std::io::ErrorKind`]. The module needs no framework; only `copy`, for backup and restore
//! ([`crate::ops::tenant_backup`]), opens a database. With the
//! `laravel` feature too, `TenantConnection::with_sqlite_directory` registers each tenant's
//! `tenant:<id>` connection as a SQLite connection to its [`TenantFile`] (ADR-0009).

#[cfg(feature = "laravel")]
pub(crate) mod admin;
pub(crate) mod copy;
mod directory;
#[cfg(feature = "laravel")]
pub(crate) mod dropping;
mod error;
mod file;
pub(crate) mod mark;
#[cfg(feature = "laravel")]
mod moves;
#[cfg(feature = "laravel")]
pub(crate) mod sweep;
mod verify;

#[cfg(test)]
mod tests;

pub use directory::SqliteDirectory;
pub use error::SqliteError;
pub use file::{EXTENSION, TenantFile};
#[cfg(feature = "laravel")]
pub(crate) use moves::SqliteMoveServer;
pub use verify::{MAIN_FILE_SQL, main_file_matches};
