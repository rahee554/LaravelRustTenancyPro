//! `tenant:restore`: load a dump into one tenant's database, refusing a dump it cannot vouch for.
//!
//! Deny by default. The dump is read once through a lexer that follows the `mysql` client
//! ([`lex`]), and every statement must be a shape `mysqldump` writes ([`head`], [`set_stmt`]):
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
//! Sequencing: nothing reaches the client until the whole file has been scanned and accepted, so
//! the `DROP TABLE` statements in a dump run only for a dump that is complete and named for this
//! tenant. A refused dump never starts a client, so it cannot drop one table and stop.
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

use super::backup::{
    BackupError, BackupSettings, ProcessRunner, TenantConnections, ToolCommand, ToolIo, check_dir,
    connection_args, path_in_dir, tenant_database,
};
use crate::tenant::TenantDatabase;

mod head;
mod lex;
mod scan;
mod set_stmt;
mod stmt;
mod tok;
pub use scan::{DumpScan, scan_dump, scan_text};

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
        if self.forced {
            out.push(
                "Warning: --force skipped the `-- Database:` header check; qualified names, USE \
                 and CREATE DATABASE were still checked."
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
    args.push(format!("--database={}", db.name.as_str()));
    Ok(ToolCommand {
        program: settings.client_program.clone(),
        args,
        env: Vec::new(),
        client_password: Some(db.password.clone()),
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

/// `tenant:restore <id> <file> [--force]`: loads the dump into that tenant's database only.
pub async fn restore_tenant(
    backend: &dyn TenancyBackend,
    connections: &dyn TenantConnections,
    runner: &dyn ProcessRunner,
    settings: &BackupSettings,
    id: &str,
    file_name: &str,
    force: bool,
) -> Result<RestoreReport, BackupError> {
    check_dir(&settings.dir)?;
    let (tenant, db) = tenant_database(backend, connections, id).await?;
    let file = path_in_dir(&settings.dir, file_name)?;
    let real = resolve_inside(&file, &settings.dir)?;
    // One handle: scan it, rewind it, give the same handle to the client.
    let mut dump = File::open(&real).map_err(io_error)?;
    let before = dump.metadata().map_err(io_error)?;
    if !before.is_file() {
        return Err(BackupError::UnsafePath("not a regular file"));
    }
    let scan = scan_dump(&mut dump)?;
    if !scan.complete {
        return Err(BackupError::Incomplete);
    }
    // `--force` relaxes only the header comparison; the two checks after it always run.
    check_dump_names(db.name.as_str(), &scan.names, force)?;
    check_switches(db.name.as_str(), &scan.switches)?;
    check_references(db.name.as_str(), &scan.references)?;
    let after = dump.metadata().map_err(io_error)?;
    if after.len() != before.len() || after.modified().ok() != before.modified().ok() {
        return Err(BackupError::UnsafePath(
            "the dump changed while it was checked",
        ));
    }
    dump.rewind().map_err(io_error)?;
    let command = restore_command(settings, &db)?;
    let io = ToolIo {
        stdin: Some(dump),
        stdout: None,
    };
    let out = runner.run(&command, io).await?;
    if !out.success {
        return Err(BackupError::ToolFailed {
            program: command.program,
            status: out.status,
            stderr: out.stderr,
        });
    }
    Ok(RestoreReport {
        tenant: tenant.as_str().to_owned(),
        database: db.name.as_str().to_owned(),
        file: real,
        forced: force,
    })
}

#[cfg(test)]
mod tests;
