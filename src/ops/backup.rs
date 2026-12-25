//! `tenant:backup`: dump one tenant's database, and only that database, to a file.
//!
//! The argument list for `mysqldump` is built by a pure function ([`dump_command`]) and run through
//! a [`ProcessRunner`], so tests use a fake and no shell is involved. The password stays a
//! [`Secret`](crate::secret::Secret) in [`ToolCommand::client_password`] until the runner writes
//! it to a private option file passed as `--defaults-file` (see `option_file`); it is never in
//! argv, in the environment (`MYSQL_PWD` is not used: other local processes can read it), in the
//! dump file, in an error or in a log line.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use crate::backend::{BackendError, BoxFuture, TenancyBackend};
use crate::identifiers::validate_identifier;
use crate::tenant::{TenantDatabase, TenantId};

mod error;
#[cfg(any(feature = "sqlite", feature = "laravel"))]
pub(crate) mod files;
mod location;
mod lock;
#[cfg(any(feature = "sqlite", feature = "laravel"))]
pub(crate) mod manifest;
#[cfg(any(feature = "sqlite", feature = "laravel"))]
pub(crate) mod offload;
pub(crate) mod option_file;
pub(crate) mod partial;
pub(crate) mod process;
mod run;
pub(crate) mod scope;
mod stop;
mod tool;
pub use error::BackupError;
pub use location::BackupLocation;
pub(crate) use lock::OperationLock;
pub use process::{SystemRunner, TOOL_TIMEOUT};
pub use run::{BackupReport, backup_tenant};
pub use scope::BackupScope;
pub use stop::{StopFlag, StoppableRunner};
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
    /// Stored routines, triggers and events: backup dumps them and restore accepts them only
    /// when this is set. Off by default (owner decision Q-0008, 1A): their bodies run later with
    /// the tenant's rights and the restore scan checks them against a deny list only.
    pub routines: bool,
    /// How long one run of a tool may take before it is killed. A large database needs more than
    /// the default, [`TOOL_TIMEOUT`]: a restore that is killed leaves the database partly loaded.
    pub timeout: Duration,
}

impl BackupSettings {
    /// Settings with the default tool names and deadline; routines, triggers and events off.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            dump_program: "mysqldump".to_owned(),
            client_program: "mysql".to_owned(),
            routines: false,
            timeout: TOOL_TIMEOUT,
        }
    }
}

/// `--routines --triggers --events` with the opt-in, else all three skipped (`--triggers` is on
/// by default in `mysqldump`, so it is turned off explicitly).
fn routine_args(routines: bool) -> [&'static str; 3] {
    if routines {
        ["--routines", "--triggers", "--events"]
    } else {
        ["--skip-routines", "--skip-triggers", "--skip-events"]
    }
}

pub(crate) fn plain(value: &str, allowed_extra: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || allowed_extra.contains(c))
}

/// `--host`, `--port`, `--protocol=TCP` and `--user`, validated, and the password checked.
///
/// - No `--no-defaults`: the runner puts `--defaults-file=<private option file>` first, which
///   reads only that file, so a local `my.cnf` cannot change the target either. MySQL ignores
///   `--defaults-file` after `--no-defaults`, so the two cannot be combined.
/// - A password the option file cannot hold (a line break, NUL or 0x1A) is refused here, before any
///   file or process exists.
/// - The host text is split by [`TenantDatabase::endpoint`] (the crate's one endpoint parser), so
///   `--host` gets the bare host (an IPv6 literal without brackets) and `--port` the port, 3306
///   when none is stored. The tools do not read `host:port` from `--host`.
/// - `--protocol=TCP` stops the client from using a local socket for `localhost`, which would
///   ignore `--port` and could reach another server.
/// - A tenant stored on another engine is refused: these are MySQL's tools.
pub(crate) fn connection_args(db: &TenantDatabase) -> Result<Vec<String>, BackupError> {
    if db.engine.is_some_and(|engine| !engine.is_mysql_family()) {
        return Err(BackupError::InvalidConnection("database engine"));
    }
    validate_identifier(db.name.as_str())
        .map_err(|_| BackupError::InvalidConnection("database name"))?;
    let (host, port) = db
        .endpoint()
        .map_err(|_| BackupError::InvalidConnection("host"))?;
    if !plain(host, ".-_:") || host.starts_with('-') {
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
    option_file::check_password(&db.password)?;
    Ok(vec![
        format!("--host={host}"),
        format!("--port={port}"),
        "--protocol=TCP".to_owned(),
        format!("--user={}", db.username),
    ])
}

/// Pure: the `mysqldump` call for one tenant database. Its stdout is wired by the caller.
///
/// `--set-gtid-purged=OFF` keeps `SET @@GLOBAL.GTID_PURGED` out of the dump: a restore must not
/// change server-wide replication state, and on a GTID server that statement fails or rewrites the
/// target's GTID history. Routines, triggers and events are dumped only when
/// [`BackupSettings::routines`] is set, so a default backup is one a default restore accepts.
pub fn dump_command(
    settings: &BackupSettings,
    db: &TenantDatabase,
) -> Result<ToolCommand, BackupError> {
    let mut args = connection_args(db)?;
    args.extend(["--set-gtid-purged=OFF", "--single-transaction"].map(str::to_owned));
    args.extend(routine_args(settings.routines).map(str::to_owned));
    // The mark is about the database, not its data: a restore writes it itself.
    let (name, mark) = (db.name.as_str(), crate::identity::MARK_TABLE);
    args.push(format!("--ignore-table={name}.{mark}"));
    args.extend(["--no-tablespaces", "--databases"].map(str::to_owned));
    args.push(db.name.as_str().to_owned());
    Ok(ToolCommand {
        program: settings.dump_program.clone(),
        args,
        env: Vec::new(),
        client_password: Some(db.password.clone()),
        timeout: settings.timeout,
        stop: None,
    })
}

/// The file name for a backup: `<tenant id>-<unix seconds>.sql`.
pub fn backup_file_name(tenant: &TenantId, unix_secs: u64) -> String {
    format!("{}-{unix_secs}.sql", tenant.as_str())
}

/// Joins `name` to `dir` only if it is one plain file name: no separator, root, drive, `.` or `..`,
/// and ends in `.sql`. Does not touch the disk.
pub fn path_in_dir(dir: &Path, name: &str) -> Result<PathBuf, BackupError> {
    let path = plain_file_in(dir, name)?;
    if path.extension().and_then(|e| e.to_str()) != Some("sql") {
        return Err(BackupError::UnsafePath("file must end in .sql"));
    }
    Ok(path)
}

/// [`path_in_dir`] for a file of any extension.
pub(crate) fn plain_file_in(dir: &Path, name: &str) -> Result<PathBuf, BackupError> {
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
