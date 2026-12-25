//! `tenant:usage`: the database size and table count, the files and the backups of each tenant.
//! The admin console can call [`tenant_usage`]; the command is a thin wrapper over it.
//!
//! Read only. Each of the three parts is measured on its own, so one unreachable database does not
//! hide the folder sizes, and one failing tenant does not stop the others.

use std::fmt;

use crate::backend::{BackendError, BoxFuture, TenancyBackend};
use crate::ops::backup::{BackupLocation, TenantConnections};
use crate::pool::ConnectionEngine;
use crate::tenant::{TenantDatabase, TenantId};
use crate::tenant_folder::TenantFolders;

mod app;
mod folder;
mod meter;
mod render;

pub use app::tenant_usage;
pub use folder::{FolderUsage, backup_files, folder_usage};
pub use meter::EngineMeter;
#[cfg(feature = "admin-console")]
pub(crate) use meter::{Detail, RELATION_LIMIT, Relations, SPLIT_LIMIT};

/// The size of one tenant database.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DatabaseUsage {
    /// Bytes, as the server (or, for SQLite, the file system) reports them.
    pub bytes: u64,
    /// Base tables, without views and the engine's own tables.
    pub tables: u64,
}

/// Measures one tenant database. [`EngineMeter`] is the one for the four supported engines.
pub trait DatabaseMeter: Send + Sync {
    /// The engine `db` is on: the stored one, or the application's default. `None` when the record
    /// names none and no default is known.
    fn engine(&self, db: &TenantDatabase) -> Option<ConnectionEngine>;

    /// The size of `tenant`'s database `db`. The error text must hold no password.
    fn measure<'a>(
        &'a self,
        tenant: &'a TenantId,
        db: &'a TenantDatabase,
    ) -> BoxFuture<'a, Result<DatabaseUsage, String>>;
}

/// What was measured for one tenant. An `Err` is why that part could not be measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantUsage {
    /// The tenant id.
    pub tenant: String,
    /// The engine its database is on, also when that could not be measured. `None` when it is not
    /// known, for example because the tenant's record cannot be read.
    pub engine: Option<ConnectionEngine>,
    /// The database.
    pub database: Result<DatabaseUsage, String>,
    /// The tenant's local `files/` folder.
    pub files: Result<FolderUsage, String>,
    /// The tenant's backups on local disk.
    pub backups: Result<FolderUsage, String>,
}

impl TenantUsage {
    /// Whether any part could not be measured.
    pub fn failed(&self) -> bool {
        self.database.is_err() || self.files.is_err() || self.backups.is_err()
    }

    /// Whether the database size is the server's estimate (MySQL and MariaDB).
    pub fn estimated(&self) -> bool {
        self.database.is_ok() && self.engine.is_some_and(ConnectionEngine::is_mysql_family)
    }
}

/// The result of one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageReport {
    /// One entry per tenant, in the order asked for.
    pub tenants: Vec<TenantUsage>,
}

/// The sums over every part that could be measured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageTotals {
    /// Tenants looked at.
    pub tenants: u64,
    /// Tenants with at least one part that failed. When not zero, the sums are too low.
    pub failed: u64,
    /// Sum of the database sizes.
    pub database_bytes: u64,
    /// Sum of the table counts.
    pub tables: u64,
    /// Sum of the tenant files.
    pub files: u64,
    /// Sum of their bytes.
    pub file_bytes: u64,
    /// Sum of the backup files.
    pub backup_files: u64,
    /// Sum of their bytes.
    pub backup_bytes: u64,
}

impl UsageReport {
    /// Adds up what was measured.
    pub fn totals(&self) -> UsageTotals {
        let mut sum = UsageTotals::default();
        for tenant in &self.tenants {
            sum.tenants += 1;
            sum.failed += u64::from(tenant.failed());
            if let Ok(db) = &tenant.database {
                sum.database_bytes = sum.database_bytes.saturating_add(db.bytes);
                sum.tables = sum.tables.saturating_add(db.tables);
            }
            if let Ok(files) = &tenant.files {
                sum.files = sum.files.saturating_add(files.files);
                sum.file_bytes = sum.file_bytes.saturating_add(files.bytes);
            }
            if let Ok(backups) = &tenant.backups {
                sum.backup_files = sum.backup_files.saturating_add(backups.files);
                sum.backup_bytes = sum.backup_bytes.saturating_add(backups.bytes);
            }
        }
        sum
    }
}

/// Why no report could be made at all.
#[derive(Debug)]
#[non_exhaustive]
pub enum UsageError {
    /// A tenant id is not valid. Holds the escaped message.
    InvalidId(String),
    /// No such tenant.
    UnknownTenant(String),
    /// The tenant list could not be read.
    Backend(BackendError),
    /// A port or a setting is missing or wrong.
    Setup(String),
}

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId(message) => f.write_str(message),
            Self::UnknownTenant(id) => write!(f, "no tenant `{id}`"),
            Self::Backend(err) => write!(f, "{err}"),
            Self::Setup(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for UsageError {}

/// The tenants to measure: the ones `requested` (each once), or every tenant when it is empty.
/// One invalid or unknown id refuses the whole request.
///
/// # Errors
///
/// [`UsageError`].
pub async fn select(
    backend: &dyn TenancyBackend,
    requested: &[String],
) -> Result<Vec<TenantId>, UsageError> {
    let invalid = |e: crate::tenant::TenantError| UsageError::InvalidId(e.to_string());
    let known = backend.tenant_ids().await.map_err(UsageError::Backend)?;
    if requested.is_empty() {
        return known
            .into_iter()
            .map(|id| TenantId::new(id).map_err(invalid))
            .collect();
    }
    let mut wanted: Vec<TenantId> = Vec::new();
    for text in requested {
        let id = TenantId::new(text.as_str()).map_err(invalid)?;
        if !known.iter().any(|k| k == id.as_str()) {
            return Err(UsageError::UnknownTenant(id.to_string()));
        }
        if !wanted.contains(&id) {
            wanted.push(id);
        }
    }
    Ok(wanted)
}

/// Where [`measure`] looks.
pub struct Sources<'a> {
    /// Where each tenant's database is.
    pub connections: &'a dyn TenantConnections,
    /// Measures a database.
    pub meter: &'a dyn DatabaseMeter,
    /// The tenant folders, when the application has them.
    pub folders: Option<&'a TenantFolders>,
    /// Where the backups are.
    pub backups: &'a BackupLocation,
    /// The central database name. A tenant record that names it is not measured.
    pub central: Option<&'a str>,
}

/// Measures the tenants one after the other. Must run inside the application.
pub async fn measure(sources: &Sources<'_>, tenants: &[TenantId]) -> Vec<TenantUsage> {
    let mut all = Vec::with_capacity(tenants.len());
    for id in tenants {
        let (engine, database) = database_of(sources, id).await;
        let (files, backups) = folders_of(sources, id).await;
        all.push(TenantUsage {
            tenant: id.to_string(),
            engine,
            database,
            files,
            backups,
        });
    }
    all
}

type Database = (Option<ConnectionEngine>, Result<DatabaseUsage, String>);

async fn database_of(sources: &Sources<'_>, id: &TenantId) -> Database {
    let db = match sources.connections.connection(id.as_str()).await {
        Ok(Some(db)) => db,
        Ok(None) => {
            let unknown = "no database connection is known for this tenant";
            return (None, Err(unknown.to_owned()));
        }
        Err(e) => return (None, Err(e.to_string())),
    };
    let engine = sources.meter.engine(&db);
    if sources
        .central
        .is_some_and(|central| db.name.as_str().eq_ignore_ascii_case(central))
    {
        let central = "the tenant record names the central database; not measured";
        return (engine, Err(central.to_owned()));
    }
    (engine, sources.meter.measure(id, &db).await)
}

type Folders = (Result<FolderUsage, String>, Result<FolderUsage, String>);

/// Walks the folders on the blocking pool.
async fn folders_of(sources: &Sources<'_>, id: &TenantId) -> Folders {
    let folders = sources.folders.cloned();
    let backups = sources.backups.clone();
    let id = id.clone();
    laravel::task::spawn_blocking(move || {
        (
            folder::tenant_files(folders.as_ref(), &id),
            folder::tenant_backups(&backups, &id),
        )
    })
    .await
    .unwrap_or_else(|_| {
        let stopped = "reading the folders stopped unexpectedly".to_owned();
        (Err(stopped.clone()), Err(stopped))
    })
}

#[cfg(test)]
mod tests;
