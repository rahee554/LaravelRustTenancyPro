//! Console command `tenant:maintenance`, over [`crate::ops::maintenance`].
//!
//! ```text
//! tenant:maintenance on <id> --confirm=<id> [--message=..] [--retry-after=N]
//! tenant:maintenance on --all --confirm=all [--message=..] [--retry-after=N]
//! tenant:maintenance on --central --confirm=central [--message=..] [--retry-after=N]
//! tenant:maintenance off <id> | --all | --central
//! tenant:maintenance status
//! ```
//!
//! It needs the application's registered [`TenantAdmin`] (as `tenant:drop` and `tenant:suspend`
//! do): without one the command fails before anything is read or written. Entries are written to
//! the `tenancy_maintenance` table on the central connection: `--connection`, or the application's
//! default connection name (`laravel::config().database.default`, which keeps the central name
//! when tenancy points the runtime default at its fail-closed sentinel).
//!
//! The command runs in its own process, so it cannot clear a web server's maintenance cache.
//! Servers see the change within `DEFAULT_MAINTENANCE_TTL` (30 seconds), or at once after the
//! application calls `invalidate()` on its `MaintenanceCache`. The command prints that reminder.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use crate::maintenance::{SqlMaintenanceStore, now_unix_seconds};
use crate::ops::admin::{AdminError, TenantAdmin};
use crate::ops::maintenance::{
    MaintenanceAction, MaintenanceChange, end_maintenance, maintenance_status, parse_action,
    select_scope, start_maintenance,
};

fn failure(err: AdminError) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

/// Put one tenant, every tenant or the central application in or out of maintenance, or list
/// what is in maintenance.
#[derive(clap::Parser)]
#[command(name = "tenant:maintenance")]
struct TenantMaintenance {
    /// `on`, `off` or `status`.
    action: String,
    /// The tenant id. Leave it out with --all or --central.
    id: Option<String>,
    /// Every tenant.
    #[arg(long)]
    all: bool,
    /// The central application.
    #[arg(long)]
    central: bool,
    /// The text the 503 shows (default: a fixed maintenance text).
    #[arg(long)]
    message: Option<String>,
    /// The `Retry-After` seconds the 503 sends (default 60).
    #[arg(long)]
    retry_after: Option<u64>,
    /// For `on`: the tenant id, `all` or `central`, exactly.
    #[arg(long)]
    confirm: Option<String>,
    /// The central database connection. Defaults to the application's default connection.
    #[arg(long)]
    connection: Option<String>,
}

#[laravel::console::command]
impl TenantMaintenance {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let action = parse_action(&self.action).map_err(failure)?;
        let connection = self
            .connection
            .clone()
            .unwrap_or_else(|| laravel::config().database.default.clone());
        let store = SqlMaintenanceStore::new(connection);
        if action == MaintenanceAction::Status {
            if self.id.is_some() || self.all || self.central {
                return Err(laravel::Error::msg(
                    "refusing: `status` lists every entry; give no tenant id, --all or --central",
                ));
            }
            for line in maintenance_status(&store).await.map_err(failure)? {
                console.line(line);
            }
            return Ok(());
        }
        let scope = select_scope(self.id.as_deref(), self.all, self.central).map_err(failure)?;
        let change = if action == MaintenanceAction::On {
            start_maintenance(
                &*admin,
                &store,
                &scope,
                self.message,
                self.retry_after,
                self.confirm.as_deref(),
                now_unix_seconds(),
            )
            .await
        } else {
            end_maintenance(&store, &scope).await
        }
        .map_err(failure)?;
        let line = match change {
            MaintenanceChange::Started => format!("{scope}: maintenance started."),
            MaintenanceChange::Updated => format!("{scope}: maintenance message updated."),
            MaintenanceChange::Ended => format!("{scope}: maintenance ended."),
            MaintenanceChange::Unchanged => format!("{scope}: already so; nothing changed."),
        };
        console.line(line);
        if change != MaintenanceChange::Unchanged {
            console.line(
                "Running servers see this when their maintenance cache expires (30 seconds by \
                 default), or at once after the application calls invalidate() on it.",
            );
        }
        Ok(())
    }
}

/// Registers `tenant:maintenance`.
pub fn register(app: &mut Registrar) {
    app.commands().add::<TenantMaintenance>();
}

#[cfg(test)]
mod tests;
