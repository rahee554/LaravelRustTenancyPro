//! The `tenant:<id>` connection for a tenant whose database is a SQLite file (feature `sqlite`,
//! ADR-0009).
//!
//! The file is the tenant's [`TenantFile`]: `<tenant id>/database/<database name>.sqlite` in the
//! operator's [`SqliteDirectory`], or `<database name>.sqlite` in the flat layout.
//! `TenantFile::for_tenant` refuses a moved directory, a Windows device
//! name, a symlink, a directory, a hard-linked file and anything that resolves elsewhere, so a
//! tenant can only ever reach its own file. Nothing here falls back to another file or to the
//! central database: every refusal is an error.
//!
//! Framework facts (laravel-rust 0.5.0, verified in the cargo registry source):
//!
//! - `ConnectionConfig::sqlite(SqliteOptions)` builds a `Source::Sqlite` connection
//!   (`laravel-rust-core-0.5.0/src/config/database.rs:250-254`, variant at `:586`); `Source`'s
//!   `Debug` prints `Sqlite([redacted])`, never the path (`:1178-1193`).
//! - `SqliteOptions::filename` sets the file and clears `in_memory` (`database.rs:1114-1118`);
//!   `create_if_missing` defaults to `false` (`:1102`, setter `:1130`).
//! - A relative filename is joined to the application base path
//!   (`laravel-rust-database-0.5.0/src/db/driver/options.rs:109-110`); the tenant file is always
//!   absolute (canonical directory), so that join never applies.
//! - The driver opens the file with `rusqlite::Connection::open_with_flags`
//!   (`laravel-rust-database-0.5.0/src/db/driver/sqlite.rs:422`); without `create_if_missing` a
//!   missing file is an open error, not a new empty database.

use laravel::config::database::{ConnectionConfig, SqliteOptions};

use super::ConnectionSettings;
use crate::sqlite::{SqliteDirectory, SqliteError, TenantFile};
use crate::tenant::Tenant;

impl ConnectionSettings {
    /// The framework connection configuration for `tenant` when tenant databases are SQLite files
    /// in `directory`: a SQLite connection to the tenant's own [`TenantFile`], with this
    /// settings' timeouts and `max_connections`.
    ///
    /// The file must already exist: a tenant whose file is gone is refused instead of being served
    /// from a new, empty database, and `create_if_missing` stays off so a file deleted after this
    /// check is an open error too. Create the file when the tenant is created. The host, user and
    /// password of `tenant.database` are not used.
    ///
    /// # Errors
    ///
    /// Any [`SqliteError`] from [`TenantFile::for_tenant`]: the directory moved or vanished, or the path
    /// is a device name, a link, a directory or resolves outside the directory.
    /// [`SqliteError::Io`] with kind `NotFound` when the file does not exist. The error text
    /// carries no path.
    pub fn sqlite_connection_config(
        &self,
        directory: &SqliteDirectory,
        tenant: &Tenant,
        max_connections: u32,
    ) -> Result<ConnectionConfig, SqliteError> {
        let file = TenantFile::for_tenant(directory, &tenant.id, &tenant.database.name)?;
        ensure_exists(&file)?;
        let options = SqliteOptions::new()
            .filename(file.path())
            .create_if_missing(false);
        let mut config = ConnectionConfig::sqlite(options).max_connections(max_connections);
        config.acquire_timeout = self.acquire_timeout;
        config.idle_timeout = Some(self.idle_timeout);
        Ok(config)
    }
}

/// Refuses a tenant file that does not exist. [`TenantFile::for_tenant`] has already refused every
/// existing entry that is not a plain file, so only "missing" is left to check.
fn ensure_exists(file: &TenantFile) -> Result<(), SqliteError> {
    match std::fs::symlink_metadata(file.path()) {
        Ok(_) => Ok(()),
        Err(error) => Err(SqliteError::Io {
            operation: "open tenant file",
            kind: error.kind(),
        }),
    }
}

#[cfg(test)]
mod tests;
