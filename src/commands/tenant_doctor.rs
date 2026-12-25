//! `tenant:doctor`: what is wrong with a tenancy setup, and how to fix each problem.
//!
//! Read only: it runs `SELECT`s, reads file metadata and calls the read methods of the ports that
//! `tenancy:check` and `tenancy:server-*` use. It never prints a driver's message, a connection
//! string or a password.

use laravel::console::{Console, clap};
use laravel::container::Registrar;

mod central;
mod host;
mod maintenance;
mod orphans;
mod report;
mod tenants;
mod wiring;

use report::Report;
use wiring::Wiring;

/// Runs every check, for one tenant or all of them.
async fn diagnose(only: Option<&str>) -> Report {
    let mut report = Report::default();
    wiring::settings(&mut report);
    let wiring = Wiring::resolve().await;
    wiring.report(&mut report);
    wiring::replaced(&mut report).await;
    central::check(&mut report, &wiring).await;
    wiring::server(&mut report, &wiring).await;
    maintenance::check(&mut report).await;
    host::check(&mut report, &wiring).await;
    tenants::check(&mut report, &wiring, only).await;
    report
}

/// Find problems in the tenancy setup. Changes nothing; exits 1 when something is broken.
#[derive(clap::Parser)]
#[command(name = "tenant:doctor")]
struct TenantDoctor {
    /// Check only this tenant's domains and database. Without it, every tenant.
    tenant: Option<String>,
    /// Print one JSON object instead of text.
    #[arg(long)]
    json: bool,
}

#[laravel::console::command]
impl TenantDoctor {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let report = diagnose(self.tenant.as_deref()).await;
        if self.json {
            console.line(report.json());
        } else {
            for line in report.lines() {
                console.line(line);
            }
        }
        Ok(u8::from(report.failed()))
    }
}

/// Registers `tenant:doctor`.
pub(super) fn register(app: &mut Registrar) {
    app.commands().add::<TenantDoctor>();
}

#[cfg(test)]
mod tests;
