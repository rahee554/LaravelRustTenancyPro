//! What the rebuild needs from a real database, and how "the same database" is decided.

use std::path::{Path, PathBuf};

use crate::backend::{BackendError, BoxFuture};
use crate::tenant::Tenant;

/// What a connection really opens, as the database server or the file system says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseIdentity {
    /// A database on a server: the kind of server (`mysql` covers MariaDB) and the name the server
    /// reports. The server's address is not part of it, so the same name on another server
    /// counts as the same database.
    Server {
        /// `mysql` or `postgres`.
        engine: &'static str,
        /// The database name.
        name: String,
    },
    /// A SQLite database: its canonical file path.
    File(PathBuf),
}

impl DatabaseIdentity {
    /// Whether both are, or may be, the same database.
    pub fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Server { engine, name },
                Self::Server {
                    engine: other_engine,
                    name: other_name,
                },
            ) => engine == other_engine && name.eq_ignore_ascii_case(other_name),
            (Self::File(a), Self::File(b)) => a == b || same_file(a, b),
            _ => false,
        }
    }
}

/// Hard links: two names of one file.
#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_file(_: &Path, _: &Path) -> bool {
    false
}

/// What the rebuild does on the database itself. The command implements it over the framework.
pub trait FreshDatabase: Send + Sync {
    /// What the tenant's connection opens, and what the central connection opens, in that order.
    fn identify<'a>(
        &'a self,
        tenant: &'a Tenant,
    ) -> BoxFuture<'a, Result<(DatabaseIdentity, DatabaseIdentity), BackendError>>;

    /// Drops every table and view of the tenant's database.
    fn drop_all<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<(), BackendError>>;

    /// Runs the seeders of the tenant's enabled modules, also those the seed ledger already lists.
    /// Returns the seeded modules.
    fn seed<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, Result<Vec<String>, BackendError>>;
}
