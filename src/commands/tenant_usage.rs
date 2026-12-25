//! Console command `tenant:usage`, over [`crate::ops::usage`].
//!
//! ```text
//! tenant:usage [<id>...] [--all] [--json | --store]
//! ```
//!
//! Without an id, or with `--all`, every tenant is measured. Read only. The exit status is 1 when
//! any part of any tenant could not be measured; the report is printed either way.

use laravel::console::{Console, clap};
use laravel::container::Registrar;

use crate::ops::usage::tenant_usage;

/// Report the database size, tables, files and backups of tenants.
#[derive(clap::Parser)]
#[command(name = "tenant:usage")]
struct TenantUsageCommand {
    /// Tenant ids. Leave out for all.
    ids: Vec<String>,
    /// Every tenant (the default without an id).
    #[arg(long, conflicts_with = "ids")]
    all: bool,
    /// Print one JSON object instead of lines.
    #[arg(long)]
    json: bool,
    /// Measure the database sizes and keep them for the admin console; for the scheduler.
    #[cfg(feature = "admin-console")]
    #[arg(long, conflicts_with = "json")]
    store: bool,
}

#[laravel::console::command]
impl TenantUsageCommand {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let ids: &[String] = if self.all { &[] } else { &self.ids };
        #[cfg(feature = "admin-console")]
        if self.store {
            let (words, failed) = crate::admin_console::store_now(ids).await?;
            console.line(words);
            return Ok(u8::from(failed));
        }
        let report = tenant_usage(ids)
            .await
            .map_err(|e| laravel::Error::msg(e.to_string()))?;
        if self.json {
            console.line(report.json().to_string());
        } else {
            for line in report.lines() {
                console.line(line);
            }
        }
        Ok(u8::from(report.totals().failed > 0))
    }
}

/// Registers `tenant:usage`.
pub fn register(app: &mut Registrar) {
    app.commands().add::<TenantUsageCommand>();
}

#[cfg(test)]
mod tests;
