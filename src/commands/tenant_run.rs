//! Console command `tenant:run`, over [`crate::run_each`].
//!
//! ```text
//! tenant:run <command> [--tenant=<id>]... [--stop-on-failure] [--concurrency=N] [-- <args>...]
//! ```
//!
//! Only a command in the application's [`TenantCommands`] runs; any other name is refused before
//! a tenant is read. Without `--tenant` every tenant is listed and the ones that are not active or
//! are in maintenance are reported as skipped. Exit status 1 when a tenant failed or the run
//! broke off; the outcomes there are by then are printed either way.
//!
//! Ctrl+C (and `SIGTERM` on Unix) starts no further tenant; the running ones finish, the report is
//! printed and the exit status is 130.
//!
//! The application must register a [`TenantJobRuntime`]. It may register its own
//! `dyn TenantSource` and `dyn MaintenanceStore`; without them the central `tenants` and
//! `tenancy_maintenance` tables are read on the application's default connection. A registered
//! one that cannot be built fails the command.

use std::sync::Arc;

use laravel::Application;
use laravel::console::{Console, Signal, clap};
use laravel::container::{Inject, Registrar};

use crate::maintenance::{MaintenanceStore, SqlMaintenanceStore};
use crate::queue::TenantJobRuntime;
use crate::run_each::{
    CancelToken, RunEach, RunReport, SqlTenantSource, StopReason, TenantCommands, TenantResult,
    TenantSource,
};
use crate::tenant::TenantId;

pub(crate) mod ports;

use ports::{Registered, registered};

/// Run a registered command for every tenant, or for the ones named.
#[derive(clap::Parser)]
#[command(name = "tenant:run")]
struct TenantRunCommand {
    /// The name of a command the application registered for tenants.
    name: String,
    /// A tenant id. Repeat for several; leave out for all.
    #[arg(long = "tenant")]
    tenants: Vec<String>,
    /// Start no further tenant after one fails.
    #[arg(long)]
    stop_on_failure: bool,
    /// How many tenants run at once, capped by the pool budget.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=64))]
    concurrency: u32,
    /// Passed to the command.
    #[arg(last = true)]
    args: Vec<String>,
}

#[laravel::console::command]
impl TenantRunCommand {
    async fn handle(
        self,
        runtime: Inject<TenantJobRuntime>,
        application: &Application,
        console: &mut Console,
    ) -> laravel::Result<u8> {
        let commands = registered::<TenantCommands>().await?;
        let Some(command) = commands.as_ref().and_then(|c| c.get(&self.name)) else {
            let allowed: Vec<&str> = commands.iter().flat_map(|c| c.names()).collect();
            let allowed = if allowed.is_empty() {
                "none is registered".to_owned()
            } else {
                allowed.join(", ")
            };
            return Err(laravel::Error::msg(format!(
                "refusing: `{}` is not registered to run per tenant. Allowed: {allowed}",
                self.name.escape_default()
            )));
        };
        let tenants = self
            .tenants
            .iter()
            .map(|id| TenantId::new(id.as_str()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| laravel::Error::msg(error.to_string()))?;

        let central = laravel::config().database.default.clone();
        let source: Arc<dyn TenantSource> = match registered::<dyn TenantSource>().await? {
            Some(source) => Arc::new(Registered(source)),
            None => Arc::new(SqlTenantSource::new(central.clone())),
        };
        let maintenance: Arc<dyn MaintenanceStore> =
            match registered::<dyn MaintenanceStore>().await? {
                Some(store) => Arc::new(Registered(store)),
                None => Arc::new(SqlMaintenanceStore::new(central)),
            };
        let cancel = CancelToken::default();
        let interrupted = cancel.clone();
        #[cfg(unix)]
        let signals = [Signal::Interrupt, Signal::Terminate];
        #[cfg(not(unix))]
        let signals = [Signal::Interrupt];
        console
            .trap(signals, move |_| interrupted.cancel())
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        let mut run = RunEach::new((*runtime).clone(), source)
            .with_maintenance(maintenance)
            .with_application(application.clone())
            .concurrency(self.concurrency as usize)
            .stop_on_failure(self.stop_on_failure)
            .cancel_token(cancel.clone());
        if !tenants.is_empty() {
            run = run.only(tenants);
        }
        let args = &self.args;
        match run.run(|tenant| command.handle(tenant, args)).await {
            Ok(report) => {
                print(&report, console);
                if cancel.is_cancelled() {
                    console.line("Interrupted: no further tenant was started.");
                    return Ok(130);
                }
                Ok(u8::from(report.failed() > 0))
            }
            Err(failure) => {
                let (error, report) = failure.into_parts();
                if !report.outcomes.is_empty() {
                    print(&report, console);
                    console.line(
                        "The run broke off. The tenants shown above as ok or failed were already \
                         run.",
                    );
                }
                Err(laravel::Error::msg(error.to_string()))
            }
        }
    }
}

pub(super) fn print(report: &RunReport, console: &mut Console) {
    for outcome in &report.outcomes {
        let tenant = &outcome.tenant;
        console.line(match &outcome.result {
            TenantResult::Ok => format!("{tenant}: ok"),
            TenantResult::Failed(message) => format!("{tenant}: failed: {message}"),
            TenantResult::Skipped(reason) => format!("{tenant}: skipped: {reason}"),
        });
        for line in &outcome.output {
            console.line(format!("  {line}"));
        }
    }
    if report.stopped == Some(StopReason::Failure) {
        console.line("Stopped after a failure; the remaining tenants were not started.");
    }
    console.line(format!(
        "{} ok, {} failed, {} skipped",
        report.succeeded(),
        report.failed(),
        report.skipped()
    ));
}

/// Registers `tenant:run`.
pub fn register(app: &mut Registrar) {
    app.commands().add::<TenantRunCommand>();
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
