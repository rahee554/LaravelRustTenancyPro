//! Console command `tenant:migrate`: one tenant, by its id or its domain, or every tenant.
//!
//! With `--all` the tenants run one after the other, and one that fails does not stop the others.
//! For many tenants at a time, with a canary first, there is `tenant:rollout`.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use super::failure;
use crate::backend::TenancyBackend;
use crate::ops::{self, MigrateReport};

/// Run pending tenant migrations. Name one tenant, by its id or `--domain`, or give `--all`.
#[derive(clap::Parser)]
#[command(name = "tenant:migrate")]
#[command(group = clap::ArgGroup::new("which").args(["id", "domain", "all"]).required(true))]
struct TenantMigrate {
    /// The id of the tenant to migrate.
    id: Option<String>,
    /// The host of the tenant to migrate. Normalized as in request handling.
    #[arg(long)]
    domain: Option<String>,
    /// Migrate every tenant, one after the other.
    #[arg(long)]
    all: bool,
    /// Show what would run and write nothing.
    #[arg(long)]
    dry_run: bool,
}

/// The result of one tenant of `--all`.
fn line(report: &MigrateReport) -> String {
    let (id, before) = (&report.tenant, report.before.len());
    if before == 0 {
        format!("{id}: up to date")
    } else if report.dry_run {
        format!("{id}: would migrate {before}: {}", report.before.join(", "))
    } else if report.after.is_empty() {
        format!("{id}: migrated {before}")
    } else {
        format!("{id}: FAILED: still pending: {}", report.after.join(", "))
    }
}

async fn all(
    backend: &dyn TenancyBackend,
    dry_run: bool,
    console: &mut Console,
) -> laravel::Result<()> {
    let mut ids = backend
        .tenant_ids()
        .await
        .map_err(|error| failure(error.into()))?;
    ids.sort();
    let mut failed = 0_usize;
    for id in &ids {
        let result = match ops::migrate_by_id(backend, id, dry_run).await {
            Ok(report) => {
                failed += usize::from(!dry_run && !report.after.is_empty());
                line(&report)
            }
            Err(error) => {
                failed += 1;
                format!("{id}: FAILED: {error}")
            }
        };
        console.line(result);
    }
    if ids.is_empty() {
        console.line("There are no tenants.");
    } else if dry_run {
        console.line("Dry run: nothing was written.");
    }
    if failed > 0 {
        return Err(laravel::Error::msg(format!(
            "{failed} of {} tenants could not be migrated; the others are done. Correct the cause \
             and run it again",
            ids.len()
        )));
    }
    Ok(())
}

#[laravel::console::command]
impl TenantMigrate {
    async fn handle(
        self,
        backend: Inject<dyn TenancyBackend>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        // The arguments allow exactly one of the three.
        let report = match (&self.id, &self.domain) {
            (Some(id), _) => ops::migrate_known(&*backend, id, self.dry_run).await,
            (None, Some(host)) => ops::migrate_tenant(&*backend, host, self.dry_run).await,
            (None, None) => return all(&*backend, self.dry_run, console).await,
        }
        .map_err(failure)?;
        for line in report.lines() {
            console.line(line);
        }
        Ok(())
    }
}

/// Registers `tenant:migrate`.
pub(super) fn register(app: &mut Registrar) {
    app.commands().add::<TenantMigrate>();
}
