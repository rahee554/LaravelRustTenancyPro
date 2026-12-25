//! [`BackupEngine`]: how tenant databases are backed up and restored.

#[cfg(feature = "sqlite")]
use std::sync::Arc;

use crate::ops::backup::BackupError;
use crate::pool::ConnectionEngine;
#[cfg(feature = "postgres")]
use crate::postgres::PgBackup;
#[cfg(feature = "sqlite")]
use crate::sqlite::SqliteDirectory;
use crate::tenant::TenantDatabase;

/// The engine of the tenant databases, for backup and restore. `Debug` prints no path and no
/// password.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum BackupEngine {
    /// MySQL or MariaDB.
    MySql,
    /// One SQLite file per tenant in this directory (feature `sqlite`).
    #[cfg(feature = "sqlite")]
    Sqlite(Arc<SqliteDirectory>),
    /// One PostgreSQL database per tenant (feature `postgres`).
    #[cfg(feature = "postgres")]
    Postgres(PgBackup),
}

/// Says which engine a tenant's database is on. A [`BackupEngine`] says the same for every tenant.
pub trait ChooseEngine: Send + Sync {
    /// The engine `database` is backed up with.
    ///
    /// # Errors
    ///
    /// [`BackupError::Refused`] when it is not known. It is never guessed.
    fn engine_for(&self, database: &TenantDatabase) -> Result<BackupEngine, BackupError>;
}

impl ChooseEngine for BackupEngine {
    fn engine_for(&self, database: &TenantDatabase) -> Result<BackupEngine, BackupError> {
        self.check_tenant(database)?;
        Ok(self.clone())
    }
}

impl BackupEngine {
    /// The name in messages and in a backup's manifest.
    pub fn name(&self) -> &'static str {
        match self {
            Self::MySql => "mysql",
            #[cfg(feature = "sqlite")]
            Self::Sqlite(_) => "sqlite",
            #[cfg(feature = "postgres")]
            Self::Postgres(_) => "postgres",
        }
    }

    /// The extension of its backup files.
    pub fn extension(&self) -> &'static str {
        match self {
            Self::MySql => "sql",
            #[cfg(feature = "sqlite")]
            Self::Sqlite(_) => "sqlite",
            #[cfg(feature = "postgres")]
            Self::Postgres(_) => "dump",
        }
    }

    /// Whether this backs up databases of `engine`.
    pub fn is_for(&self, engine: ConnectionEngine) -> bool {
        match self {
            Self::MySql => engine.is_mysql_family(),
            #[cfg(feature = "sqlite")]
            Self::Sqlite(_) => engine == ConnectionEngine::Sqlite,
            #[cfg(feature = "postgres")]
            Self::Postgres(_) => engine == ConnectionEngine::Postgres,
        }
    }

    /// Refuses a tenant whose record names another engine than this one.
    pub(super) fn check_tenant(&self, db: &TenantDatabase) -> Result<(), BackupError> {
        match db.engine {
            Some(engine) if !self.is_for(engine) => Err(BackupError::Refused(format!(
                "the tenant's database is on `{engine}`, but the registered backup engine is {}",
                self.name()
            ))),
            _ => Ok(()),
        }
    }

    /// Refuses a file of another engine by its extension, before it is opened.
    pub(super) fn check_file(&self, name: &str) -> Result<(), BackupError> {
        let found = std::path::Path::new(name)
            .extension()
            .and_then(|e| e.to_str());
        let other = match found {
            Some(ext) if ext == self.extension() => return Ok(()),
            Some("sql") => "a MySQL dump (.sql)",
            Some("sqlite") => "a SQLite backup (.sqlite)",
            Some("dump") => "a PostgreSQL archive (.dump)",
            _ => {
                return Err(BackupError::UnsafePath(match self.extension() {
                    "sqlite" => "file must end in .sqlite",
                    "dump" => "file must end in .dump",
                    _ => "file must end in .sql",
                }));
            }
        };
        Err(BackupError::WrongEngine {
            engine: self.name(),
            file: other.to_owned(),
        })
    }
}

/// The same databases as the HTTP layer, the queue worker and `tenant:seed` open. For PostgreSQL this
/// is [`PgBackup::new`] with the engine's TLS mode; register [`BackupEngine::Postgres`] yourself when
/// it needs another schema, an owner login or other programs.
#[cfg(feature = "laravel")]
impl From<&crate::middleware::TenantEngine> for BackupEngine {
    fn from(engine: &crate::middleware::TenantEngine) -> Self {
        use crate::middleware::TenantEngine;
        match engine {
            TenantEngine::MySql | TenantEngine::MariaDb => Self::MySql,
            #[cfg(feature = "sqlite")]
            TenantEngine::Sqlite(directory) => Self::Sqlite(directory.clone()),
            #[cfg(feature = "postgres")]
            TenantEngine::Postgres(settings) => Self::Postgres(PgBackup::new(*settings)),
        }
    }
}
