//! SQLite tenant databases: one file per tenant database, confined to one directory.
//!
//! Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/database/sqlite.rs
//!
//! A tenant database named `tenant_acme` is the file `tenant_acme.sqlite` in the configured
//! directory. The name is a [`DatabaseName`](crate::tenant::DatabaseName), so it has already passed
//! the crate's identifier allow-list (`[A-Za-z0-9_]{1,64}`, see [`crate::identifiers`]).
//!
//! - [`SqliteDirectory`] canonicalises the directory and refuses a relative path or a non-directory.
//! - [`TenantFile`] builds the file path and refuses any existing entry that is not a plain file
//!   with one hard link, living at that exact path.
//! - [`main_file_matches`] checks that an open connection's `main` database is that file.
//!
//! Errors never carry a path or a password: [`SqliteError`] holds only a fixed message or an
//! [`std::io::ErrorKind`]. This module does not open connections and needs no framework. With the
//! `laravel` feature too, `TenantConnection::with_sqlite_directory` registers each tenant's
//! `tenant:<id>` connection as a SQLite connection to its [`TenantFile`] (ADR-0009).

mod directory;
mod error;
mod file;
mod verify;

#[cfg(test)]
mod tests;

pub use directory::SqliteDirectory;
pub use error::SqliteError;
pub use file::{EXTENSION, TenantFile};
pub use verify::{MAIN_FILE_SQL, main_file_matches};
