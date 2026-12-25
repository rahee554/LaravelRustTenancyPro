//! Console command `tenant:sync`, over [`crate::syncing`].
//!
//! ```text
//! tenant:sync <resource> [--tenant=<id>]... [--dry-run] [--delete --confirm=<resource> [--force]]
//!             [--concurrency=N] [--queue]
//! ```
//!
//! Exit status 1 when a tenant failed or the run broke off, 130 after Ctrl+C.

use laravel::console::{Console, Signal, clap};
use laravel::container::Registrar;

use crate::run_each::CancelToken;
use crate::syncing::{SyncJob, SyncOptions, execute, prepare};
use crate::tenant::TenantId;

/// Copy the chosen central rows of a registered resource into tenant databases.
#[derive(clap::Parser)]
#[command(name = "tenant:sync")]
struct TenantSync {
    /// A resource the application registered in `SyncResources`.
    resource: String,
    /// A tenant id. Repeat for several; leave out for all.
    #[arg(long = "tenant")]
    tenants: Vec<String>,
    /// Count what would change and write nothing.
    #[arg(long)]
    dry_run: bool,
    /// Also delete the rows the sync inserted that are no longer chosen.
    #[arg(long)]
    delete: bool,
    /// Must equal the resource name exactly, with `--delete`.
    #[arg(long)]
    confirm: Option<String>,
    /// Needed with `--delete` in production.
    #[arg(long)]
    force: bool,
    /// How many tenants run at once, capped by the pool budget.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=64))]
    concurrency: u32,
    /// Queue the sync instead of running it now.
    #[arg(long)]
    queue: bool,
}

#[laravel::console::command]
impl TenantSync {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        if self.delete && !self.dry_run {
            if self.confirm.as_deref() != Some(self.resource.as_str()) {
                return Err(laravel::Error::msg(
                    "refusing: --delete needs --confirm=<resource>",
                ));
            }
            if laravel::config().app.env.is_production() && !self.force {
                return Err(laravel::Error::msg(
                    "refusing: --delete in production needs --force",
                ));
            }
        }
        let tenants = self
            .tenants
            .iter()
            .map(|id| TenantId::new(id.as_str()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        // Also refuses an unknown resource or target before anything is queued.
        let (resource, run) = prepare(&self.resource, &tenants).await?;
        if self.queue {
            if self.dry_run {
                return Err(laravel::Error::msg(
                    "refusing: a dry run is not queued; leave out --queue",
                ));
            }
            let mut job = SyncJob::all(self.resource.as_str()).only(tenants);
            if self.delete {
                job = job.delete();
            }
            laravel::queue::dispatch(job).await?;
            console.line(format!("Queued: sync of {}", resource.name()));
            return Ok(0);
        }
        let cancel = CancelToken::default();
        let interrupted = cancel.clone();
        #[cfg(unix)]
        let signals = [Signal::Interrupt, Signal::Terminate];
        #[cfg(not(unix))]
        let signals = [Signal::Interrupt];
        console
            .trap(signals, move |_| interrupted.cancel())
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        let run = run
            .concurrency(self.concurrency as usize)
            .cancel_token(cancel.clone());
        let options = SyncOptions {
            delete: self.delete,
            dry_run: self.dry_run,
        };
        match execute(&run, resource, options).await {
            Ok(report) => {
                super::tenant_run::print(&report, console);
                if cancel.is_cancelled() {
                    console.line("Interrupted: no further tenant was started.");
                    return Ok(130);
                }
                Ok(u8::from(report.failed() > 0))
            }
            Err(failure) => {
                let (error, report) = failure.into_parts();
                if !report.outcomes.is_empty() {
                    super::tenant_run::print(&report, console);
                }
                Err(laravel::Error::msg(error.to_string()))
            }
        }
    }
}

/// Registers `tenant:sync`.
pub(crate) fn register(app: &mut Registrar) {
    app.commands().add::<TenantSync>();
}
