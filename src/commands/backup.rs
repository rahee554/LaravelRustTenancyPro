//! Console commands `tenant:backup` and `tenant:restore`.
//!
//! The backup directory comes from `TENANCY_PRO_BACKUP_DIR`, which is required: without it the
//! commands fail and touch nothing. `TENANCY_PRO_MYSQLDUMP` and `TENANCY_PRO_MYSQL` override the
//! tool paths. The application registers a [`TenantConnections`] with
//! `Registrar::instance_as::<dyn TenantConnections>`; [`register`] adds the real
//! [`SystemRunner`] as the default [`ProcessRunner`], and a later `instance_as` replaces it.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use crate::backend::TenancyBackend;
use crate::ops::backup::{
    BackupError, BackupSettings, ProcessRunner, SystemRunner, TenantConnections, backup_tenant,
};
use crate::ops::restore::restore_tenant;

fn failure(err: BackupError) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

pub(super) fn settings() -> laravel::Result<BackupSettings> {
    let dir = std::env::var("TENANCY_PRO_BACKUP_DIR")
        .ok()
        .filter(|dir| !dir.trim().is_empty())
        .ok_or_else(|| laravel::Error::msg("TENANCY_PRO_BACKUP_DIR is not set"))?;
    let mut settings = BackupSettings::new(dir);
    if let Ok(program) = std::env::var("TENANCY_PRO_MYSQLDUMP") {
        settings.dump_program = program;
    }
    if let Ok(program) = std::env::var("TENANCY_PRO_MYSQL") {
        settings.client_program = program;
    }
    Ok(settings)
}

/// Dump one tenant's database into the backup directory.
#[derive(clap::Parser)]
#[command(name = "tenant:backup")]
struct TenantBackup {
    /// The id of the tenant to back up.
    id: String,
}

#[laravel::console::command]
impl TenantBackup {
    async fn handle(
        self,
        backend: Inject<dyn TenancyBackend>,
        connections: Inject<dyn TenantConnections>,
        runner: Inject<dyn ProcessRunner>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let report = backup_tenant(
            &*backend,
            &*connections,
            &*runner,
            &settings()?,
            &self.id,
            now,
        )
        .await
        .map_err(failure)?;
        for line in report.lines() {
            console.line(line);
        }
        Ok(())
    }
}

/// Load a dump file from the backup directory into one tenant's database.
#[derive(clap::Parser)]
#[command(name = "tenant:restore")]
struct TenantRestore {
    /// The id of the tenant to restore.
    id: String,
    /// The dump file name inside the backup directory.
    file: String,
    /// Restore even if the dump does not name this tenant's database.
    #[arg(long)]
    force: bool,
}

#[laravel::console::command]
impl TenantRestore {
    async fn handle(
        self,
        backend: Inject<dyn TenancyBackend>,
        connections: Inject<dyn TenantConnections>,
        runner: Inject<dyn ProcessRunner>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let report = restore_tenant(
            &*backend,
            &*connections,
            &*runner,
            &settings()?,
            &self.id,
            &self.file,
            self.force,
        )
        .await
        .map_err(failure)?;
        for line in report.lines() {
            console.line(line);
        }
        Ok(())
    }
}

/// Registers `tenant:backup` and `tenant:restore`, and the default process runner.
pub fn register(app: &mut Registrar) {
    app.instance_as::<dyn ProcessRunner>(Arc::new(SystemRunner));
    app.commands().add::<TenantBackup>().add::<TenantRestore>();
}
