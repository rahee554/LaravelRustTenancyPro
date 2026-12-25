//! `tenant:backup <id>`: dump one tenant's database to `<id>-<time>.sql`.
//!
//! The dump goes to `<name>.sql.partial` through the one handle [`claim_file`] returns (the tool
//! gets a clone of that handle; the name is never reopened). Only after the tool succeeded, the
//! file ends with `-- Dump completed` and has been synced is it given its final name, so no
//! half-written file ever carries a `.sql` name, and a cancelled call leaves nothing behind.
//!
//! Ordering contract (each step runs only after the one before it succeeded):
//! 1. the partial file is created (`create_new`, never an existing name);
//! 2. the tool runs and must succeed;
//! 3. the file must end with `-- Dump completed`, then it is synced;
//! 4. the file handle is closed, so the next step never works on an open file;
//! 5. the partial is hard-linked to the final name (never overwriting), then its own name removed.
//!
//! On any failure the handle is closed first and the partial removed second ([`Partial::discard`]),
//! so a remove never races an open handle; the guard declared after the handle would otherwise
//! drop first. A final name never exists before step 5.

use std::path::PathBuf;

use super::partial::{Partial, ends_complete, partial_path};
use super::process::claim_file;
use super::{
    BackupError, BackupSettings, ProcessRunner, TenantConnections, ToolIo, backup_file_name,
    check_dir, dump_command, path_in_dir, tenant_database,
};
use crate::backend::TenancyBackend;

/// What `tenant:backup` wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupReport {
    /// The tenant.
    pub tenant: String,
    /// Its database name.
    pub database: String,
    /// The dump file.
    pub file: PathBuf,
    /// A problem that did not stop the backup, such as a partial name that could not be removed.
    pub warning: Option<String>,
}

impl BackupReport {
    /// Output lines for the console.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![format!(
            "Backed up tenant {} (database {}) to {}",
            self.tenant,
            self.database,
            self.file.display()
        )];
        out.extend(self.warning.iter().map(|w| format!("Warning: {w}")));
        out
    }
}

fn io_error(e: std::io::Error) -> BackupError {
    BackupError::Io(e.kind().to_string())
}

/// `tenant:backup <id>`: dumps only that tenant's database into the backup directory.
pub async fn backup_tenant(
    backend: &dyn TenancyBackend,
    connections: &dyn TenantConnections,
    runner: &dyn ProcessRunner,
    settings: &BackupSettings,
    id: &str,
    unix_secs: u64,
) -> Result<BackupReport, BackupError> {
    check_dir(&settings.dir)?;
    let (tenant, db) = tenant_database(backend, connections, id).await?;
    let target = path_in_dir(&settings.dir, &backup_file_name(&tenant, unix_secs))?;
    let command = dump_command(settings, &db)?;
    if target.symlink_metadata().is_ok() {
        return Err(BackupError::AlreadyExists); // an earlier backup is never touched
    }
    let partial = partial_path(&target);
    let mut file = claim_file(&partial)?; // only a file this call created is ever removed
    let guard = Partial::new(partial);
    let io = ToolIo {
        stdin: None,
        stdout: Some(file.try_clone().map_err(io_error)?),
    };
    let failure = match runner.run(&command, io).await {
        Ok(out) if out.success => None,
        Ok(out) => Some(BackupError::ToolFailed {
            program: command.program.clone(),
            status: out.status,
            stderr: out.stderr,
        }),
        Err(err) => Some(err),
    };
    let failure = match failure {
        Some(err) => Some(err),
        None => match ends_complete(&mut file) {
            Ok(true) => file.sync_all().err().map(io_error),
            Ok(false) => Some(BackupError::Incomplete),
            Err(err) => Some(err),
        },
    };
    drop(file); // close before the partial is removed or linked
    if let Some(err) = failure {
        return Err(match guard.discard() {
            Ok(()) => err,
            Err(cleanup) => BackupError::CleanupFailed {
                original: err.to_string(),
                cleanup,
            },
        });
    }
    let warning = guard.publish(&target)?.map(|why| {
        format!("the backup is complete, but its temporary name could not be removed ({why})")
    });
    Ok(BackupReport {
        tenant: tenant.as_str().to_owned(),
        database: db.name.as_str().to_owned(),
        file: target,
        warning,
    })
}
