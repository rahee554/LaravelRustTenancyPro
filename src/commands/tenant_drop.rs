//! Console command `tenant:drop`.
//!
//! A deletion has a waiting period: without `--now` the command drops nothing and prints the
//! `tenant:schedule-drop` command. With `--now` it makes a backup, as `tenant:purge-due` does, and
//! then drops; a failed backup stops the drop. `--no-backup` skips the backup, for a tenant whose
//! database is already gone or was never finished.
//!
//! With or without a backup the tenant's lock is held until the drop has returned, so it is refused
//! while a backup or restore of the tenant runs, and none starts during it.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use super::backup::{now, stop_on_signal};
use crate::ops::admin::TenantAdmin;
use crate::tenant::TenantId;

/// Drop a tenant and its database at once. Needs `--now`, `--confirm=<tenant id>` and a tenant that
/// is not active. Without `--now` it only prints how to schedule the deletion.
#[derive(clap::Parser)]
#[command(name = "tenant:drop")]
struct TenantDrop {
    /// The tenant id.
    id: String,
    /// Must equal the tenant id exactly.
    #[arg(long)]
    confirm: Option<String>,
    /// Drop now, with no waiting period. A backup is made first.
    #[arg(long)]
    now: bool,
    /// Skip that backup. Only with `--now`.
    #[arg(long, requires = "now")]
    no_backup: bool,
}

/// What to run instead. The id is checked, so this is a line to copy.
fn schedule_instead(id: &TenantId) -> String {
    format!(
        "refusing: `tenant:drop` deletes a tenant at once, with no waiting period.\n\
         Schedule the deletion: tenant:schedule-drop {id} --confirm={id}\n\
         When the waiting period is over: tenant:purge-due --execute\n\
         To back up and drop it now: tenant:drop {id} --confirm={id} --now"
    )
}

#[laravel::console::command]
impl TenantDrop {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let id = TenantId::new(&self.id).map_err(|e| laravel::Error::msg(e.to_string()))?;
        if !self.now {
            return Err(laravel::Error::msg(schedule_instead(&id)));
        }
        let confirm = self.confirm.as_deref();
        let note = if self.no_backup {
            crate::backups::drop_without_backup(&*admin, id.as_str(), confirm).await?
        } else {
            let stop = stop_on_signal(console)?;
            crate::backups::drop_now(&*admin, id.as_str(), confirm, now()?, stop).await?
        };
        let note = note.map(|note| format!(" ({note})")).unwrap_or_default();
        console.line(format!("Dropped tenant: {id}{note}"));
        Ok(())
    }
}

/// Registers `tenant:drop`.
pub fn register(app: &mut Registrar) {
    app.commands().add::<TenantDrop>();
}
