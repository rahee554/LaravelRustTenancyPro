//! Console commands `tenant:backup` and `tenant:restore`.
//!
//! Both work for every engine: which one, where the backups are and which tools run is decided by
//! [`crate::backups`], which an application can call too. The application registers a
//! [`TenantConnections`] with `Registrar::instance_as::<dyn TenantConnections>`. `tenant:restore`
//! also needs the registered [`TenantAdmin`] (the tenant record and its status); without one it
//! fails and touches nothing. It needs `--confirm=<id>`, refuses an active tenant without `--live`,
//! and writes a pre-restore backup first unless `--no-backup` is given (refused with `--live`).
//!
//! Stored routines, triggers and events are off by default: `tenant:backup` dumps those of MySQL
//! only with `TENANCY_PRO_BACKUP_ROUTINES=true`, and `tenant:restore` accepts stored code only with
//! `--allow-routines`. Ctrl-C, SIGTERM and SIGHUP stop both commands cleanly (see
//! [`stop_on_signal`]). [`register`] adds the real [`SystemRunner`] as the default
//! [`ProcessRunner`], and a later `instance_as` replaces it.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use laravel::console::{Console, Signal, clap};
use laravel::container::{Inject, Registrar};

use crate::backend::TenancyBackend;
use crate::backups::Setup;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::{BackupError, ProcessRunner, StopFlag, SystemRunner, TenantConnections};
use crate::ops::restore::{PreRestoreBackup, RestoreRequest};
use crate::ops::tenant_backup::{TenantBackups, restore_lines};

fn failure(err: BackupError) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

/// Seconds since 1970. A clock before that is refused: a backup would be named, and a deletion
/// scheduled, with a time that means nothing once the clock is corrected.
pub(super) fn now() -> laravel::Result<u64> {
    unix_seconds(SystemTime::now())
}

fn unix_seconds(at: SystemTime) -> laravel::Result<u64> {
    at.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| laravel::Error::msg("the system clock is before 1970"))
}

#[cfg(unix)]
fn stop_signals() -> Vec<Signal> {
    let mut signals = vec![Signal::Interrupt, Signal::Terminate];
    if !hangup_ignored() {
        signals.push(Signal::Hangup);
    }
    signals
}

#[cfg(not(unix))]
fn stop_signals() -> Vec<Signal> {
    vec![Signal::Interrupt]
}

/// A flag that Ctrl-C or, on Unix, SIGTERM or SIGHUP (the terminal was closed) sets from now until
/// the command returns. The signal then no longer ends the process, which would leave the password
/// option file and a partial dump behind, so everything the command does next must look at the flag.
/// Under `nohup` SIGHUP stays ignored.
pub(super) fn stop_on_signal(console: &Console) -> laravel::Result<StopFlag> {
    let flag = StopFlag::default();
    let stop = flag.clone();
    console.trap(stop_signals(), move |_| stop.stop())?;
    Ok(flag)
}

/// Whether this process was started with SIGHUP ignored, as `nohup` does. Known on Linux only; a
/// trap would undo it, and closing the terminal would then stop the run after all.
#[cfg(unix)]
fn hangup_ignored() -> bool {
    std::fs::read_to_string("/proc/self/status").is_ok_and(|status| ignores_hangup(&status))
}

/// Reads the `SigIgn` mask of `/proc/<pid>/status`: hexadecimal, bit 0 is signal 1, SIGHUP.
#[cfg(any(unix, test))]
fn ignores_hangup(status: &str) -> bool {
    status
        .lines()
        .find_map(|line| line.strip_prefix("SigIgn:"))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
        .is_some_and(|mask| mask & 1 == 1)
}

/// Write a backup of one tenant's database.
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
        crate::errorlog::about_tenant(&self.id);
        let now = now()?;
        let setup = Setup::for_backup().await?;
        let backups = TenantBackups {
            backend: &*backend,
            connections: &*connections,
            runner: &*runner,
            engine: &setup.engine,
            location: &setup.location,
            settings: &setup.settings,
            stop: stop_on_signal(console)?,
        };
        let report = backups.backup(&self.id, now).await.map_err(failure)?;
        for line in report.lines() {
            console.line(line);
        }
        Ok(())
    }
}

/// Put the data of a backup in the place of one tenant's current data.
///
/// Needs `--confirm=<id>`. An active tenant is refused unless `--live` is given: suspend it first
/// (`tenant:suspend`), wait for `TENANCY_PRO_CACHE_TTL` so running servers stop serving it from
/// their cache, then restore. A backup of the current data (`<id>-<time>.<extension>`) is written first;
/// `--no-backup` skips it and is refused with `--live`. What an active tenant writes after that backup
/// is lost.
///
/// PostgreSQL: a restore that was cut off (a crash, not an error) leaves the earlier data in another
/// schema. `--put-back` instead of a file goes back to it, after a backup of what is there now.
#[derive(clap::Parser)]
#[command(name = "tenant:restore")]
struct TenantRestore {
    /// The id of the tenant to restore.
    id: String,
    /// The backup file name inside the tenant's backup directory.
    #[arg(required_unless_present = "put_back")]
    file: Option<String>,
    /// Must repeat the tenant id: the restore replaces that tenant's data.
    #[arg(long)]
    confirm: Option<String>,
    /// Skip only the check that the backup names this tenant (MySQL: the `-- Database:` header). The
    /// engine, the checksum and what a dump writes to are still checked.
    #[arg(long)]
    force: bool,
    /// Accept stored routines, triggers and events in the backup (refused by default; `--force`
    /// does not imply this).
    #[arg(long)]
    allow_routines: bool,
    /// Restore a tenant that is active and may be serving requests. What it writes meanwhile is lost.
    #[arg(long)]
    live: bool,
    /// Skip the pre-restore backup. Refused with `--live`.
    #[arg(long)]
    no_backup: bool,
    /// PostgreSQL: go back to the data a restore that was cut off had moved aside.
    #[arg(long, conflicts_with_all = ["file", "force", "allow_routines", "no_backup"])]
    put_back: bool,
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
        crate::errorlog::about_tenant(&self.id);
        // Only the flag opts in to restoring routines; the pre-restore backup follows the
        // backup's environment setting, as `tenant:backup` does.
        let setup = Setup::for_restore(self.allow_routines).await?;
        let backup = if self.no_backup {
            None
        } else {
            Some(PreRestoreBackup {
                routines: crate::backups::routines()?,
                unix_secs: now()?,
            })
        };
        let backups = TenantBackups {
            backend: &*backend,
            connections: &*connections,
            runner: &*runner,
            engine: &setup.engine,
            location: &setup.location,
            settings: &setup.settings,
            stop: stop_on_signal(console)?,
        };
        let request = RestoreRequest {
            id: &self.id,
            file: self.file.as_deref().unwrap_or_default(),
            confirm: self.confirm.as_deref(),
            force: self.force,
            live: self.live,
            backup,
        };
        if self.put_back {
            let report = backups.put_back(&*admin, &request).await.map_err(failure)?;
            for line in report.lines() {
                console.line(line);
            }
            return Ok(());
        }
        let report = backups.restore(&*admin, &request).await.map_err(failure)?;
        for line in restore_lines(&report) {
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
    use std::time::{Duration, UNIX_EPOCH};

    use super::{TenantRestore, unix_seconds};
    use laravel::console::clap::Parser;

    #[test]
    fn a_clock_before_1970_is_refused() {
        let second = Duration::from_secs(1);
        assert_eq!(unix_seconds(UNIX_EPOCH + second).unwrap(), 1);
        assert!(unix_seconds(UNIX_EPOCH - second).is_err());
    }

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
    fn putting_the_earlier_data_back_takes_no_file_and_always_a_backup() {
        let parse = |args: &[&str]| {
            let mut all = vec!["tenant:restore", "a"];
            all.extend(args);
            TenantRestore::try_parse_from(all)
        };
        assert!(parse(&[]).is_err(), "a file or --put-back");
        let back = parse(&["--put-back", "--confirm=a"]).unwrap();
        assert!(back.put_back && back.file.is_none() && !back.no_backup);
        assert!(parse(&["--put-back", "--live"]).is_ok());
        for extra in ["a-1.dump", "--no-backup", "--force", "--allow-routines"] {
            assert!(parse(&["--put-back", extra]).is_err(), "{extra}");
        }
    }

    #[test]
    fn nohup_is_read_from_the_ignored_signals() {
        let status =
            |mask: &str| format!("Name:\tapp\nSigBlk:\t01\nSigIgn:\t{mask}\nSigCgt:\t01\n");
        assert!(super::ignores_hangup(&status("0000000000000001")));
        assert!(super::ignores_hangup(&status("0000000000001001")));
        assert!(!super::ignores_hangup(&status("0000000000001000")));
        assert!(!super::ignores_hangup("Name:\tapp\n"));
    }
}
