//! `tenant:backup`: dump one tenant's database, and only that database, to a file.
//!
//! The argument list for `mysqldump` is built by a pure function ([`dump_command`]) and run through
//! a [`ProcessRunner`], so tests use a fake and no shell is involved. The password goes to the tool
//! in the `MYSQL_PWD` environment variable, wrapped in [`Secret`]; it is never in argv, in the
//! dump file, in an error or in a log line.

use std::path::{Component, Path, PathBuf};

use crate::backend::{BackendError, BoxFuture, TenancyBackend};
use crate::identifiers::validate_identifier;
use crate::secret::Secret;
use crate::tenant::{TenantDatabase, TenantId};

mod error;
mod partial;
mod process;
mod run;
mod tool;
pub use error::BackupError;
pub use process::{SystemRunner, TOOL_TIMEOUT};
pub use run::{BackupReport, backup_tenant};
pub use tool::{ProcessRunner, ToolCommand, ToolIo, ToolOutput};

/// Where a tenant's database is. Supplied by the application, next to its [`TenancyBackend`].
pub trait TenantConnections: Send + Sync {
    /// The tenant's database location and login, or `None` when unknown.
    fn connection<'a>(
        &'a self,
        tenant_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TenantDatabase>, BackendError>>;
}

/// Backup directory and tool names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSettings {
    /// Existing directory that holds the dump files.
    pub dir: PathBuf,
    /// The dump program.
    pub dump_program: String,
    /// The client program used by restore.
    pub client_program: String,
}

impl BackupSettings {
    /// Settings with the default tool names.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            dump_program: "mysqldump".to_owned(),
            client_program: "mysql".to_owned(),
        }
    }
}

fn plain(value: &str, allowed_extra: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || allowed_extra.contains(c))
}

/// `--no-defaults`, `--host` and `--user`, validated. `--no-defaults` must come first and keeps a
/// local `my.cnf` from changing the target.
pub(crate) fn connection_args(db: &TenantDatabase) -> Result<Vec<String>, BackupError> {
    validate_identifier(db.name.as_str())
        .map_err(|_| BackupError::InvalidConnection("database name"))?;
    if !plain(&db.host, ".-_:[]") || db.host.starts_with('-') {
        return Err(BackupError::InvalidConnection("host"));
    }
    if db.username.is_empty()
        || db
            .username
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(BackupError::InvalidConnection("user"));
    }
    Ok(vec![
        "--no-defaults".to_owned(),
        format!("--host={}", db.host),
        format!("--user={}", db.username),
    ])
}

pub(crate) fn password_env(db: &TenantDatabase) -> Vec<(String, Secret)> {
    if db.password.expose().is_empty() {
        Vec::new()
    } else {
        vec![("MYSQL_PWD".to_owned(), db.password.clone())]
    }
}

/// Pure: the `mysqldump` call for one tenant database. Its stdout is wired by the caller.
pub fn dump_command(
    settings: &BackupSettings,
    db: &TenantDatabase,
) -> Result<ToolCommand, BackupError> {
    let mut args = connection_args(db)?;
    args.extend(
        [
            "--single-transaction",
            "--routines",
            "--triggers",
            "--events",
            "--no-tablespaces",
            "--databases",
        ]
        .map(str::to_owned),
    );
    args.push(db.name.as_str().to_owned());
    Ok(ToolCommand {
        program: settings.dump_program.clone(),
        args,
        env: password_env(db),
    })
}

/// The file name for a backup: `<tenant id>-<unix seconds>.sql`.
pub fn backup_file_name(tenant: &TenantId, unix_secs: u64) -> String {
    format!("{}-{unix_secs}.sql", tenant.as_str())
}

/// Joins `name` to `dir` only if it is one plain file name: no separator, root, drive, `.` or `..`. Does not touch the disk.
pub fn path_in_dir(dir: &Path, name: &str) -> Result<PathBuf, BackupError> {
    // Reject Windows separators and drive/stream colons on every platform, so behaviour (and the
    // tests) do not depend on the host OS.
    if name.is_empty() || name.contains(['\0', '\\', ':']) {
        return Err(BackupError::UnsafePath("empty or invalid file name"));
    }
    let relative = Path::new(name);
    let mut parts = relative.components();
    let single = matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none();
    if !single {
        return Err(BackupError::UnsafePath(
            "not a single plain file name (traversal, separator or absolute path)",
        ));
    }
    if relative.extension().and_then(|e| e.to_str()) != Some("sql") {
        return Err(BackupError::UnsafePath("file must end in .sql"));
    }
    Ok(dir.join(relative))
}

/// Looks up the tenant and its connection. Fails closed on an unknown tenant or no connection.
pub(crate) async fn tenant_database(
    backend: &dyn TenancyBackend,
    connections: &dyn TenantConnections,
    id: &str,
) -> Result<(TenantId, TenantDatabase), BackupError> {
    let tenant = TenantId::new(id).map_err(|_| BackupError::InvalidTenantId)?;
    if !backend
        .tenant_ids()
        .await?
        .iter()
        .any(|known| known == tenant.as_str())
    {
        return Err(BackupError::UnknownTenant(tenant.as_str().to_owned()));
    }
    let db = connections
        .connection(tenant.as_str())
        .await?
        .ok_or_else(|| BackupError::NoConnection(tenant.as_str().to_owned()))?;
    Ok((tenant, db))
}

pub(crate) fn check_dir(dir: &Path) -> Result<(), BackupError> {
    if dir.is_dir() {
        Ok(())
    } else {
        Err(BackupError::UnsafePath("backup directory does not exist"))
    }
}

#[cfg(test)]
mod tests;
