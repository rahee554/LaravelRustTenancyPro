//! Console commands `tenant:backup` and `tenant:restore`.
//!
//! The backup directory comes from `TENANCY_PRO_BACKUP_DIR`, which is required: without it the
//! commands fail and touch nothing. `TENANCY_PRO_MYSQLDUMP` and `TENANCY_PRO_MYSQL` override the
//! tool paths. Stored routines, triggers and events are off by default: `tenant:backup` dumps
//! them only with `TENANCY_PRO_BACKUP_ROUTINES=true`, and `tenant:restore` accepts them only with
//! `--allow-routines`. The application registers a [`TenantConnections`] with
//! `Registrar::instance_as::<dyn TenantConnections>`. `tenant:restore` also needs the registered
//! [`TenantAdmin`] (the tenant record and its status); without one it fails and touches nothing.
//! It needs `--confirm=<id>`, refuses an active tenant without `--live`, and writes a pre-restore
//! backup first unless `--no-backup` is given (refused with `--live`). [`register`] adds the real
//! [`SystemRunner`] as the default [`ProcessRunner`], and a later `instance_as` replaces it.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use crate::backend::TenancyBackend;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::{
    BackupError, BackupSettings, ProcessRunner, SystemRunner, TenantConnections, backup_tenant,
};
use crate::ops::restore::{PreRestoreBackup, RestoreRequest, restore_tenant};

fn failure(err: BackupError) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

fn settings() -> laravel::Result<BackupSettings> {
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

/// `TENANCY_PRO_BACKUP_ROUTINES`: `true` or `1` makes `tenant:backup` dump routines, triggers and
/// events; unset, empty, `false` or `0` leaves them out. Any other value is refused.
fn backup_routines(value: Option<String>) -> laravel::Result<bool> {
    match value.as_deref().map(str::trim) {
        None | Some("" | "0" | "false") => Ok(false),
        Some("1" | "true") => Ok(true),
        Some(_) => Err(laravel::Error::msg(
            "TENANCY_PRO_BACKUP_ROUTINES must be true or false",
        )),
    }
}

/// The settings of a dump: [`settings`] with `TENANCY_PRO_BACKUP_ROUTINES`.
pub(super) fn backup_settings() -> laravel::Result<BackupSettings> {
    let mut settings = settings()?;
    settings.routines = backup_routines(std::env::var("TENANCY_PRO_BACKUP_ROUTINES").ok())?;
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
        let settings = backup_settings()?;
        let report = backup_tenant(&*backend, &*connections, &*runner, &settings, &self.id, now)
            .await
            .map_err(failure)?;
        for line in report.lines() {
            console.line(line);
        }
        Ok(())
    }
}

/// Load a dump file from the backup directory into one tenant's database.
///
/// Needs `--confirm=<id>`. An active tenant is refused unless `--live` is given: suspend it first
/// (`tenant:suspend`), wait for `TENANCY_PRO_CACHE_TTL` so running servers stop serving it from
/// their cache, then restore. A backup of the current data (`<id>-<time>.sql`) is written first;
/// `--no-backup` skips it and is refused with `--live`.
#[derive(clap::Parser)]
#[command(name = "tenant:restore")]
struct TenantRestore {
    /// The id of the tenant to restore.
    id: String,
    /// The dump file name inside the backup directory.
    file: String,
    /// Must repeat the tenant id: the restore replaces that tenant's data.
    #[arg(long)]
    confirm: Option<String>,
    /// Skip only the `-- Database:` header comparison; qualified names, USE and CREATE DATABASE are still checked.
    #[arg(long)]
    force: bool,
    /// Accept stored routines, triggers and events in the dump (refused by default; `--force`
    /// does not imply this).
    #[arg(long)]
    allow_routines: bool,
    /// Restore a tenant that is active and may be serving requests.
    #[arg(long)]
    live: bool,
    /// Skip the pre-restore backup. Refused with `--live`.
    #[arg(long)]
    no_backup: bool,
}

#[laravel::console::command]
impl TenantRestore {
    async fn handle(
        self,
        backend: Inject<dyn TenancyBackend>,
        connections: Inject<dyn TenantConnections>,
        admin: Inject<dyn TenantAdmin>,
        runner: Inject<dyn ProcessRunner>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        // Only the flag opts in to restoring routines; the pre-restore backup follows the
        // backup's environment setting, as `tenant:backup` does.
        let mut settings = settings()?;
        settings.routines = self.allow_routines;
        let backup = if self.no_backup {
            None
        } else {
            let routines = backup_routines(std::env::var("TENANCY_PRO_BACKUP_ROUTINES").ok())?;
            Some(PreRestoreBackup::now(routines))
        };
        let request = RestoreRequest {
            id: &self.id,
            file: &self.file,
            confirm: self.confirm.as_deref(),
            force: self.force,
            live: self.live,
            backup,
        };
        let report = restore_tenant(
            &*backend,
            &*connections,
            &*admin,
            &*runner,
            &settings,
            &request,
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

#[cfg(test)]
mod tests {
    use super::{TenantRestore, backup_routines};
    use laravel::console::clap::Parser;

    #[test]
    fn restore_parses_the_guard_flags_and_defaults_to_a_backup_without_live() {
        let plain = TenantRestore::try_parse_from(["tenant:restore", "a", "a.sql"]).unwrap();
        assert_eq!(plain.confirm, None);
        assert!(!plain.live && !plain.no_backup && !plain.force);
        let all = TenantRestore::try_parse_from([
            "tenant:restore",
            "a",
            "a.sql",
            "--confirm=a",
            "--live",
            "--no-backup",
        ])
        .unwrap();
        assert_eq!(all.confirm.as_deref(), Some("a"));
        assert!(all.live && all.no_backup);
    }

    #[test]
    fn routines_are_off_unless_the_setting_says_true() {
        for off in [None, Some(""), Some("0"), Some("false"), Some(" false ")] {
            assert!(!backup_routines(off.map(str::to_owned)).unwrap(), "{off:?}");
        }
        for on in ["1", "true", " true"] {
            assert!(backup_routines(Some(on.to_owned())).unwrap(), "{on:?}");
        }
        for bad in ["yes", "TRUE", "on", "2"] {
            assert!(backup_routines(Some(bad.to_owned())).is_err(), "{bad:?}");
        }
    }
}
