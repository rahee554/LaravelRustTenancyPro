//! `tenant:restore`: load a dump into one tenant's database, refusing a dump it cannot vouch for.
//!
//! Deny by default. The dump is read once through a lexer that follows the `mysql` client
//! (`lex`), and every statement must be a shape `mysqldump` writes (`head`, `set_stmt`):
//! anything else, any backslash command, any `DELIMITER` that is not a routine wrapper, any
//! `SET sql_mode` that could switch on `NO_BACKSLASH_ESCAPES` or `ANSI_QUOTES`, and any statement
//! the scanner cannot fully account for, is refused as unreadable, `--force` or not. Every
//! qualified name (`db.table`, `` `db`.`t` ``) and the `USE`/`CREATE DATABASE` targets must be the
//! tenant's database, and the file must end with `-- Dump completed`, so a partial file is
//! refused. `--force` only skips the comparison of the names in `-- Database:` header comments
//! (for example a dump taken from another tenant's database without `--databases`). A qualified
//! name of another database (`other.t`) and a `USE` or `CREATE DATABASE` of another database are
//! refused even with `--force`: the connection is opened on the tenant's database, and such a
//! statement would act outside it.
//!
//! Stored routines, triggers and events are refused unless [`BackupSettings::routines`] is set
//! (`tenant:restore --allow-routines`; `--force` does not imply it). Their bodies run later with
//! the tenant's rights and are checked against a deny list only, so they are an explicit opt-in,
//! the same one `tenant:backup` needs to write them.
//!
//! Sequencing: nothing reaches the client until the whole file has been scanned and accepted, so
//! the `DROP TABLE` statements in a dump run only for a dump that is complete and named for this
//! tenant. A refused dump never starts a client, so it cannot drop one table and stop.
//!
//! Right before the load the database is emptied (`clear`), so that it ends with what the dump holds
//! and nothing made since. From that call until the whole dump is in, the database says that a restore
//! of this tenant is not finished ([`crate::identity`]), however it is cut off.
//!
//! The live-tenant guard (`guard`) runs around the scan: `--confirm=<id>` first, before any file
//! or database access; then the tenant record (unknown, central database, a record that names
//! another database, active without `--live`); then the scan; then the pre-restore backup; then
//! the record again, so a tenant that became active meanwhile is refused. Order in
//! [`restore_tenant`]: confirm, directory and connection, target, path and scan, backup, target
//! again, file unchanged, empty the database, client.
//!
//! The scan and the `mysql` client use the same open file handle: the file is opened once,
//! scanned, rewound and handed to the client. What stays open is a write to the file by another
//! process with access to the backup directory between the scan and the client's read (the size
//! and modification time are compared to narrow that window, not to close it). Keep the directory
//! private to the application user.
//!
//! The scanner is still not a SQL parser. The real guarantee is the MySQL login's grants: give
//! the tenant's login rights on its own database only, and a dump that names another database
//! cannot write to it, whatever the scanner misses. A server whose global `sql_mode` already has
//! `NO_BACKSLASH_ESCAPES` or `ANSI_QUOTES` reads quotes differently from the scanner; the
//! tenant's login should not run with those modes.

use std::fs::File;
use std::io::Seek;
use std::path::{Path, PathBuf};

use crate::backend::TenancyBackend;

use super::admin::TenantAdmin;
use super::backup::{
    BackupError, BackupSettings, ProcessRunner, TenantConnections, ToolCommand, ToolIo, check_dir,
    connection_args, path_in_dir, tenant_database,
};
use super::tenant_backup::BeforeLoad;
use crate::tenant::TenantDatabase;

mod body;
mod clear;
pub(crate) mod guard;
mod head;
mod lanes;
mod lex;
mod row_alias;
mod scan;
mod set_stmt;
mod stmt;
mod tok;
pub use guard::{PreRestoreBackup, RestoreRequest};
pub use scan::{DumpScan, scan_dump, scan_dump_with, scan_text, scan_text_with};

/// What `--live` can cost, on every engine.
pub(crate) const LIVE_WARNING: &str = "Warning: --live replaced the data of a tenant that may have been \
    serving requests. What it wrote after the backup just before that is in no backup and is lost. \
    Running servers may hold cached data until TENANCY_PRO_CACHE_TTL passes.";

/// What `tenant:restore` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// The tenant.
    pub tenant: String,
    /// Its database.
    pub database: String,
    /// The dump file that was loaded.
    pub file: PathBuf,
    /// Whether the name check was overridden.
    pub forced: bool,
    /// Whether routines, triggers and events were accepted (`--allow-routines`).
    pub routines: bool,
    /// The backup written before the dump was loaded; `None` with `--no-backup`.
    pub pre_restore_backup: Option<PathBuf>,
    /// Whether an active tenant was restored (`--live`).
    pub live: bool,
}

impl RestoreReport {
    /// Output lines for the console.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![format!(
            "Restored tenant {} (database {}) from {}",
            self.tenant,
            self.database,
            self.file.display()
        )];
        match &self.pre_restore_backup {
            Some(path) => out.push(format!("Pre-restore backup: {}", path.display())),
            None => out.push("Warning: --no-backup: no pre-restore backup was taken.".to_owned()),
        }
        if self.live {
            out.push(LIVE_WARNING.to_owned());
        }
        if self.forced {
            out.push(
                "Warning: --force skipped the `-- Database:` header check; qualified names, USE \
                 and CREATE DATABASE were still checked."
                    .to_owned(),
            );
        }
        if self.routines {
            out.push(
                "Warning: --allow-routines accepted stored routines, triggers and events; their \
                 bodies are checked against a deny list only."
                    .to_owned(),
            );
        }
        out
    }
}

/// Pure: the `mysql` call that loads a dump into the tenant's database. The dump arrives on stdin
/// from the caller's open file; the password reaches the client in a private option file the
/// runner writes from [`ToolCommand::client_password`], never in argv or `MYSQL_PWD`.
pub fn restore_command(
    settings: &BackupSettings,
    db: &TenantDatabase,
) -> Result<ToolCommand, BackupError> {
    let mut args = connection_args(db)?;
    // The client reads the dump as utf8mb4, a set the scanner can follow; the dump itself may
    // only `SET NAMES` to another spelling of utf8 (see `set_stmt`).
    args.push("--default-character-set=utf8mb4".to_owned());
    // Client commands (`system`, `source`, `\!`, ...) are off, `DELIMITER` stays: the second line
    // behind the scan, which refuses most of them. It must stay: a MySQL 8.4 client takes a buffer
    // that holds only a version comment for empty and reads the next line as a command. After
    // `/*! CREATE VIEW v AS SELECT 1 */` the line `charset gbk` is the rest of the view for the
    // scanner and the server, but without this option the client would run it, and then read quotes
    // and backslashes in another character set than the scanner did.
    args.push("--binary-mode".to_owned());
    args.push(format!("--database={}", db.name.as_str()));
    Ok(ToolCommand {
        program: settings.client_program.clone(),
        args,
        env: Vec::new(),
        client_password: Some(db.password.clone()),
        timeout: settings.timeout,
        stop: None,
    })
}

/// Fails unless every name in the dump is the tenant's database (and at least one is present),
/// or `force` is set. With `force` the names may still only differ in header comments:
/// [`restore_tenant`] also runs [`check_references`] and [`check_switches`], which `force` does
/// not relax.
pub fn check_dump_names(expected: &str, found: &[String], force: bool) -> Result<(), BackupError> {
    let matches = !found.is_empty() && found.iter().all(|n| n == expected);
    if matches || force {
        return Ok(());
    }
    Err(BackupError::DatabaseMismatch {
        expected: expected.to_owned(),
        found: found.iter().map(|n| format!("{n:?}")).collect(),
    })
}

/// Fails when `USE` or `CREATE DATABASE` in the dump names any database but the tenant's, even
/// with `--force`: the connection is opened on the tenant's database, and a switch would write
/// somewhere else. `--force` only skips the comparison of the other names.
pub fn check_switches(expected: &str, switches: &[String]) -> Result<(), BackupError> {
    if switches.iter().all(|n| n == expected) {
        return Ok(());
    }
    Err(BackupError::ForeignSwitch {
        expected: expected.to_owned(),
        found: switches
            .iter()
            .filter(|n| *n != expected)
            .map(|n| format!("{n:?}"))
            .collect(),
    })
}

/// Fails when a SQL statement in the dump names any database but the tenant's in a qualified name
/// (`other.t`, `` `other`.`t` ``), even with `--force`: such a statement acts on that database
/// whatever the connection's default is. `references` is [`DumpScan::references`]; header comment
/// names are not in it, so they stay the only thing `--force` relaxes.
pub fn check_references(expected: &str, references: &[String]) -> Result<(), BackupError> {
    if references.iter().all(|n| n == expected) {
        return Ok(());
    }
    Err(BackupError::ForeignReference {
        expected: expected.to_owned(),
        found: references
            .iter()
            .filter(|n| *n != expected)
            .map(|n| format!("{n:?}"))
            .collect(),
    })
}

/// Resolves symlinks and `..`: the real file must sit directly in the real backup directory.
pub fn resolve_inside(file: &Path, dir: &Path) -> Result<PathBuf, BackupError> {
    let real = file.canonicalize().map_err(io_error)?;
    let real_dir = dir.canonicalize().map_err(io_error)?;
    if real.parent() != Some(real_dir.as_path()) {
        return Err(BackupError::UnsafePath(
            "file resolves outside the backup directory",
        ));
    }
    Ok(real)
}

fn io_error(e: std::io::Error) -> BackupError {
    BackupError::Io(e.kind().to_string())
}

/// `tenant:restore <id> <file> --confirm=<id> [--force] [--live] [--no-backup]`: loads the dump
/// into that tenant's database only, after the live-tenant guard (see the module docs).
pub async fn restore_tenant(
    backend: &dyn TenancyBackend,
    connections: &dyn TenantConnections,
    admin: &dyn TenantAdmin,
    runner: &dyn ProcessRunner,
    settings: &BackupSettings,
    request: &RestoreRequest<'_>,
) -> Result<RestoreReport, BackupError> {
    restore_tenant_with(
        (backend, connections),
        admin,
        runner,
        settings,
        request,
        None,
    )
    .await
}

/// [`restore_tenant`], with a last step before the client may start.
pub(super) async fn restore_tenant_with(
    (backend, connections): (&dyn TenancyBackend, &dyn TenantConnections),
    admin: &dyn TenantAdmin,
    runner: &dyn ProcessRunner,
    settings: &BackupSettings,
    request: &RestoreRequest<'_>,
    before_load: Option<&dyn BeforeLoad>,
) -> Result<RestoreReport, BackupError> {
    // Confirmation and flags before any file or database access.
    guard::check_request(request)?;
    check_dir(&settings.dir)?;
    let (tenant, db) = tenant_database(backend, connections, request.id).await?;
    guard::check_target(admin, &tenant, &db, request.live).await?;
    let force = request.force;
    let file = path_in_dir(&settings.dir, request.file)?;
    let real = resolve_inside(&file, &settings.dir)?;
    // One handle: scan it, rewind it, give the same handle to the client.
    let mut dump = File::open(&real).map_err(io_error)?;
    let before = dump.metadata().map_err(io_error)?;
    if !before.is_file() {
        return Err(BackupError::UnsafePath("not a regular file"));
    }
    // Routines only with the explicit opt-in; `--force` never implies it.
    let scan = scan_dump_with(&mut dump, settings.routines)?;
    if !scan.complete {
        return Err(BackupError::Incomplete);
    }
    // `--force` relaxes only the header comparison; the two checks after it always run.
    check_dump_names(db.name.as_str(), &scan.names, force)?;
    check_switches(db.name.as_str(), &scan.switches)?;
    check_references(db.name.as_str(), &scan.references)?;
    // The dump is accepted; only now is the safety copy worth taking.
    let pre_restore_backup = match request.backup {
        Some(backup) => {
            let saved =
                guard::take_backup(backend, connections, runner, settings, &tenant, backup).await?;
            clear::check_way_back(&saved, &db, backup.routines)?;
            Some(saved)
        }
        None => None,
    };
    // The status may have changed while the backup ran.
    guard::check_target(admin, &tenant, &db, request.live).await?;
    let after = dump.metadata().map_err(io_error)?;
    if after.len() != before.len() || after.modified().ok() != before.modified().ok() {
        return Err(BackupError::UnsafePath(
            "the dump changed while it was checked",
        ));
    }
    dump.rewind().map_err(io_error)?;
    let command = restore_command(settings, &db)?;
    let clear = clear::clear_command(settings, &db, &tenant)?;
    let end = clear::end_command(settings, &db)?;
    if let Some(hook) = before_load
        && let Err(cause) = hook.before_load().await
    {
        return Err(BackupError::NotRestored {
            cause: Box::new(cause),
            pre_restore_backup,
        });
    }
    let io = ToolIo {
        stdin: Some(dump),
        stdout: None,
    };
    let empty = || ToolIo {
        stdin: None,
        stdout: None,
    };
    let failure = match run(runner, clear, empty()).await {
        None => match run(runner, command, io).await {
            None => run(runner, end, empty()).await,
            failed => failed,
        },
        // Nothing has run at all.
        Some(missing @ BackupError::ToolMissing(_)) => return Err(missing),
        failed => failed,
    };
    // A dump is not loaded in one transaction, so once the client may have started, the error says
    // that the database can be partly restored and where its earlier data is.
    match failure {
        None => {}
        Some(BackupError::Cancelled) => {
            return Err(BackupError::RestoreCancelled { pre_restore_backup });
        }
        Some(cause) => {
            return Err(BackupError::RestoreFailed {
                cause: Box::new(cause),
                pre_restore_backup,
            });
        }
    }
    Ok(RestoreReport {
        tenant: tenant.as_str().to_owned(),
        database: db.name.as_str().to_owned(),
        file: real,
        forced: force,
        routines: settings.routines,
        pre_restore_backup,
        live: request.live,
    })
}

/// Runs one client call: why it failed, if it did.
async fn run(runner: &dyn ProcessRunner, command: ToolCommand, io: ToolIo) -> Option<BackupError> {
    match runner.run(&command, io).await {
        Ok(out) if out.success => None,
        Ok(out) => Some(BackupError::ToolFailed {
            program: command.program,
            status: out.status,
            stderr: out.stderr,
        }),
        Err(err) => Some(err),
    }
}

#[cfg(test)]
mod tests;
