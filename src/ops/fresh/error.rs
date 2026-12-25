//! Why `tenant:migrate-fresh` did not finish, and what to do then.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::backend::BackendError;
use crate::ops::backup::BackupError;

/// A migration run that failed after the tables were dropped.
#[derive(Debug)]
pub struct MigrationFailure {
    /// The tenant.
    pub tenant: String,
    /// One of its domains, for `tenant:migrate`.
    pub domain: Option<String>,
    /// The failure.
    pub cause: BackendError,
    /// The migrations recorded as run.
    pub applied: Vec<String>,
    /// The migrations that have not run.
    pub pending: Vec<String>,
    /// The backup taken before the drop.
    pub backup: Option<PathBuf>,
}

/// Why `tenant:migrate-fresh` did not finish. Every variant up to
/// [`Cancelled`](Self::Cancelled) means that nothing was dropped. No text holds a credential.
#[derive(Debug)]
#[non_exhaustive]
pub enum FreshError {
    /// `--all` was given.
    AllRefused,
    /// No tenant id was given.
    MissingId,
    /// The id is not a valid tenant id.
    InvalidTenantId,
    /// `--confirm=<id>` is missing or differs from the id.
    ConfirmationRequired(String),
    /// `--force` is missing.
    ForceRequired,
    /// The environment is not `local` and `--production` is missing.
    ProductionRequired,
    /// `--live` was given with `--no-backup`.
    LiveNeedsBackup,
    /// The tenant is active and `--live` was not given.
    Active(String),
    /// The tenant's create is not finished.
    Unfinished(String),
    /// The database is the central one.
    CentralDatabase(String),
    /// The record names another database than the connection opens.
    TargetMismatch {
        /// The database in the tenant record.
        record: String,
        /// The database the connection opens.
        connection: String,
    },
    /// Another tenant's record names the same database.
    SharedDatabase {
        /// The database.
        database: String,
        /// The other tenant.
        other: String,
    },
    /// The tenant, its connection, its folder or its lock was refused.
    Refused(Box<BackupError>),
    /// The tenant list or the migration set could not be read.
    Backend(BackendError),
    /// The tenant or central database could not be opened or asked for its identity.
    Unreachable(BackendError),
    /// The application has no tenant migration for this tenant.
    NoMigrations(String),
    /// The backup before the drop failed.
    BackupFailed(String),
    /// A stop was requested before the drop.
    Cancelled,
    /// The drop failed; some tables may be gone.
    DropFailed {
        /// The tenant.
        tenant: String,
        /// The failure.
        cause: BackendError,
        /// The backup taken before the drop.
        backup: Option<PathBuf>,
    },
    /// The drop ran, but the backend still reads recorded migrations: it looks at another
    /// database than the one that was emptied.
    NotEmptied {
        /// The tenant.
        tenant: String,
        /// How many migrations are still recorded.
        recorded: usize,
        /// The backup taken before the drop.
        backup: Option<PathBuf>,
    },
    /// The migrations failed after the drop.
    MigrateFailed(Box<MigrationFailure>),
    /// The tables are rebuilt, but a seeder failed.
    SeedFailed {
        /// The tenant.
        tenant: String,
        /// The failure.
        cause: BackendError,
        /// The backup taken before the drop.
        backup: Option<PathBuf>,
    },
}

/// The command that runs the rebuild again.
fn again(tenant: &str) -> String {
    format!("tenant:migrate-fresh {tenant} --confirm={tenant} --force (plus the flags you used)")
}

/// How to get the earlier data back.
fn earlier(tenant: &str, backup: Option<&Path>) -> String {
    match backup.and_then(Path::file_name) {
        Some(file) => format!(
            "To get the earlier data back: tenant:restore {tenant} {} --confirm={tenant}",
            file.to_string_lossy()
        ),
        None => "No backup was taken, so the earlier data cannot be brought back".to_owned(),
    }
}

impl fmt::Display for FreshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AllRefused => {
                f.write_str("tenant:migrate-fresh rebuilds one tenant at a time; --all is refused")
            }
            Self::MissingId => f.write_str("name the tenant to rebuild"),
            Self::InvalidTenantId => f.write_str("invalid tenant id"),
            Self::ConfirmationRequired(id) => write!(
                f,
                "this drops every table of tenant `{id}`; pass --confirm={id} to proceed"
            ),
            Self::ForceRequired => {
                f.write_str("this drops every table of the tenant; pass --force to proceed")
            }
            Self::ProductionRequired => {
                f.write_str("the environment is not `local`; pass --production to drop tables here")
            }
            Self::LiveNeedsBackup => {
                f.write_str("--live needs the backup; --no-backup is allowed only without --live")
            }
            Self::Unfinished(id) => write!(
                f,
                "tenant `{id}` is not finished; run its tenant:create again, or drop it"
            ),
            Self::Active(id) => write!(
                f,
                "tenant `{id}` is active and may be serving requests; suspend it \
                 (tenant:suspend), wait for TENANCY_PRO_CACHE_TTL, then run this, or pass --live"
            ),
            Self::CentralDatabase(name) => {
                write!(f, "`{name}` is the central database, or opens it; refused")
            }
            Self::TargetMismatch { record, connection } => write!(
                f,
                "the tenant record names database `{record}` but its connection opens \
                 `{connection}`; refused"
            ),
            Self::SharedDatabase { database, other } => write!(
                f,
                "tenant `{other}` uses the database `{database}` too; dropping its tables would \
                 destroy that tenant's data, so this is refused"
            ),
            Self::Refused(err) => write!(f, "{err}"),
            Self::Backend(err) => write!(f, "{err}; nothing was dropped"),
            Self::Unreachable(err) => write!(
                f,
                "the database could not be checked, so nothing was dropped: {err}"
            ),
            Self::NoMigrations(id) => write!(
                f,
                "there is no tenant migration for `{id}`, so nothing would be rebuilt; refused"
            ),
            Self::BackupFailed(why) => {
                write!(f, "the backup failed, so nothing was dropped: {why}")
            }
            Self::Cancelled => f.write_str("the run was cancelled; nothing was dropped"),
            Self::DropFailed {
                tenant,
                cause,
                backup,
            } => write!(
                f,
                "dropping the tables failed: {cause}. Some tables may be gone and no migration \
                 ran. Fix the cause and run {} again. {}",
                again(tenant),
                earlier(tenant, backup.as_deref())
            ),
            Self::NotEmptied {
                tenant,
                recorded,
                backup,
            } => write!(
                f,
                "the tables were dropped, but {recorded} migration(s) are still recorded: the \
                 migration backend reads another database than the one tenant connections open. \
                 No migration ran. Make both use the same database. {}",
                earlier(tenant, backup.as_deref())
            ),
            Self::MigrateFailed(failure) => {
                let list = |names: &[String]| match names {
                    [] => "none".to_owned(),
                    _ => names.join(", "),
                };
                write!(
                    f,
                    "the tables were dropped and the migrations failed: {}. Applied: {}. \
                     Pending: {}. Fix the cause, then run ",
                    failure.cause,
                    list(&failure.applied),
                    list(&failure.pending)
                )?;
                if let Some(domain) = &failure.domain {
                    write!(f, "tenant:migrate --domain={domain} for the rest, or run ")?;
                }
                write!(
                    f,
                    "{}. {}",
                    again(&failure.tenant),
                    earlier(&failure.tenant, failure.backup.as_deref())
                )
            }
            Self::SeedFailed {
                tenant,
                cause,
                backup,
            } => write!(
                f,
                "the tables were rebuilt but seeding failed: {cause}. The data may be partly \
                 seeded. Fix the cause and run {} with --seed again. {}",
                again(tenant),
                earlier(tenant, backup.as_deref())
            ),
        }
    }
}

impl std::error::Error for FreshError {}

impl From<BackupError> for FreshError {
    fn from(err: BackupError) -> Self {
        match err {
            BackupError::TenantActive(id) => Self::Active(id),
            BackupError::CentralDatabase(name) => Self::CentralDatabase(name),
            BackupError::TargetMismatch { record, connection } => {
                Self::TargetMismatch { record, connection }
            }
            other => Self::Refused(Box::new(other)),
        }
    }
}

impl From<BackendError> for FreshError {
    fn from(err: BackendError) -> Self {
        Self::Backend(err)
    }
}
