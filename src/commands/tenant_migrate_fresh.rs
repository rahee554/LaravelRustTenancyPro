//! Console command `tenant:migrate-fresh`, over [`crate::ops::fresh`].
//!
//! ```text
//! tenant:migrate-fresh <id> --confirm=<id> --force [--production] [--live] [--no-backup] [--seed]
//! ```
//!
//! It drops every table and view of one tenant's database and runs its tenant migrations again.
//! It needs what `tenant:restore` needs: `TenancyBackend`, `TenantConnections`, `TenantAdmin` and
//! `ProcessRunner`. `--seed` also needs `TenantModuleStore`, `SeedLedger`, `ModuleSeeders`;
//! a missing one fails the command before anything is dropped.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use super::backup::{now, stop_on_signal};
use crate::backend::TenancyBackend;
use crate::backups::Setup;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::{ProcessRunner, TenantConnections};
use crate::ops::fresh::{FreshError, FreshRequest, check_fresh_request, migrate_fresh};
use crate::ops::tenant_backup::TenantBackups;

mod database;

use database::FrameworkDatabase;

fn failure(err: FreshError) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

/// Drop every table of one tenant's database and run its migrations again.
///
/// Needs `--confirm=<id>` and `--force`, and `--production` outside the `local` environment. A
/// backup is written first unless `--no-backup` is given.
#[derive(clap::Parser)]
#[command(name = "tenant:migrate-fresh")]
struct TenantMigrateFresh {
    /// The tenant id.
    id: Option<String>,
    /// Must repeat the tenant id: all of that tenant's data is dropped.
    #[arg(long)]
    confirm: Option<String>,
    /// Required: the command destroys data.
    #[arg(long)]
    force: bool,
    /// Required when the environment is not `local`.
    #[arg(long)]
    production: bool,
    /// Rebuild a tenant that is active and may be serving requests.
    #[arg(long)]
    live: bool,
    /// Skip the backup before the drop. Refused with `--live`.
    #[arg(long)]
    no_backup: bool,
    /// Run the seeders of the tenant's enabled modules after the migrations.
    #[arg(long)]
    seed: bool,
    /// Always refused; here to say why.
    #[arg(long, hide = true)]
    all: bool,
}

#[laravel::console::command]
impl TenantMigrateFresh {
    async fn handle(
        self,
        backend: Inject<dyn TenancyBackend>,
        connections: Inject<dyn TenantConnections>,
        admin: Inject<dyn TenantAdmin>,
        runner: Inject<dyn ProcessRunner>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let now = now()?;
        let request = FreshRequest {
            id: self.id.as_deref(),
            all: self.all,
            confirm: self.confirm.as_deref(),
            force: self.force,
            production: self.production,
            local: laravel::config().app.env.is_local(),
            live: self.live,
            backup: (!self.no_backup).then_some(now),
            seed: self.seed,
        };
        // Before anything is resolved or connected.
        check_fresh_request(&request).map_err(failure)?;
        let setup = Setup::for_backup().await?;
        let database = FrameworkDatabase::new(setup.engine.clone(), self.seed).await?;
        let backups = TenantBackups {
            backend: &*backend,
            connections: &*connections,
            runner: &*runner,
            engine: &setup.engine,
            location: &setup.location,
            settings: &setup.settings,
            stop: stop_on_signal(console)?,
        };
        let report = migrate_fresh(&backups, &*admin, &database, &request)
            .await
            .map_err(failure)?;
        for line in report.lines() {
            console.line(line);
        }
        Ok(())
    }
}

/// Registers `tenant:migrate-fresh`.
pub fn register(app: &mut Registrar) {
    app.commands().add::<TenantMigrateFresh>();
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
