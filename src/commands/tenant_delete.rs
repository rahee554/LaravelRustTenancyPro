//! Console commands `tenant:schedule-drop` and `tenant:purge-due` (OPS-002).
//!
//! They need a registered [`DeletionSchedule`] next to the [`TenantAdmin`] (`mysql::MysqlTenancy`
//! registers both). Scheduling drops nothing. `tenant:purge-due` is a dry run unless `--execute` is
//! given, and an execute run takes a backup first unless `--no-backup` is given; the backup holds
//! routines, triggers and events when `TENANCY_PRO_BACKUP_ROUTINES` says so, as `tenant:backup`
//! does. Exit code is non-zero when any tenant failed.

use std::time::{SystemTime, UNIX_EPOCH};

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use super::backup::backup_settings;
use crate::backend::TenancyBackend;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::{ProcessRunner, TenantConnections};
use crate::ops::delete::{
    BackupBeforeDrop, BeforeDrop, DEFAULT_GRACE_DAYS, DeleteError, DeletionSchedule, NoBackup,
    cancel_deletion, purge_due, schedule_deletion,
};

/// Refuses a clock before 1970: a schedule made with it would be due at once when it is corrected.
fn now() -> laravel::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| laravel::Error::msg("the system clock is before 1970"))
}

fn failure(err: DeleteError) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

/// Schedule a non-active tenant for deletion after a grace period. Drops nothing.
#[derive(clap::Parser)]
#[command(name = "tenant:schedule-drop")]
struct TenantScheduleDrop {
    /// The tenant id.
    id: String,
    /// Must equal the tenant id exactly. Not needed with `--cancel`.
    #[arg(long)]
    confirm: Option<String>,
    /// Grace period in days before `tenant:purge-due` may drop it.
    #[arg(long, default_value_t = DEFAULT_GRACE_DAYS)]
    days: u32,
    /// Remove the schedule instead of adding one.
    #[arg(long)]
    cancel: bool,
}

#[laravel::console::command]
impl TenantScheduleDrop {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        schedule: Inject<dyn DeletionSchedule>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        if self.cancel {
            cancel_deletion(&*admin, &*schedule, &self.id)
                .await
                .map_err(failure)?;
            console.line(format!("Cancelled scheduled deletion: {}", self.id));
            return Ok(());
        }
        let at = schedule_deletion(
            &*admin,
            &*schedule,
            &self.id,
            self.confirm.as_deref(),
            self.days,
            now()?,
        )
        .await
        .map_err(failure)?;
        console.line(format!(
            "Scheduled tenant {} for deletion after unix time {at} ({} days). Nothing was dropped.",
            self.id, self.days
        ));
        Ok(())
    }
}

/// Drop every tenant whose grace period is over. A dry run unless `--execute` is given.
#[derive(clap::Parser)]
#[command(name = "tenant:purge-due")]
struct TenantPurgeDue {
    /// Actually back up and drop. Without it only the due list is printed.
    #[arg(long)]
    execute: bool,
    /// Skip the backup before each drop. Only with `--execute`.
    #[arg(long)]
    no_backup: bool,
}

#[laravel::console::command]
impl TenantPurgeDue {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        schedule: Inject<dyn DeletionSchedule>,
        backend: Inject<dyn TenancyBackend>,
        connections: Inject<dyn TenantConnections>,
        runner: Inject<dyn ProcessRunner>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let at = now()?;
        let entries = if self.execute && !self.no_backup {
            let settings = backup_settings()?;
            let hook = BackupBeforeDrop {
                backend: &*backend,
                connections: &*connections,
                runner: &*runner,
                settings: &settings,
                unix_secs: at,
            };
            purge_due(&*admin, &*schedule, &hook, at, true).await
        } else {
            let hook: &dyn BeforeDrop = &NoBackup;
            purge_due(&*admin, &*schedule, hook, at, self.execute).await
        }
        .map_err(failure)?;
        if entries.is_empty() {
            console.line("Nothing is due.");
        }
        for entry in &entries {
            console.line(entry.line());
        }
        if !self.execute && !entries.is_empty() {
            console.line("Dry run: nothing was dropped. Pass --execute to purge.");
        }
        let failed = entries.iter().filter(|e| e.failed()).count();
        if failed > 0 {
            return Err(laravel::Error::msg(format!(
                "{failed} tenant(s) could not be purged and stay scheduled; fix the cause and rerun"
            )));
        }
        Ok(())
    }
}

/// Registers `tenant:schedule-drop` and `tenant:purge-due`.
pub fn register(app: &mut Registrar) {
    app.commands()
        .add::<TenantScheduleDrop>()
        .add::<TenantPurgeDue>();
}
