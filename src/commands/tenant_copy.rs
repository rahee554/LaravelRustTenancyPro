//! Console command `tenant:copy`, over [`crate::moves::copy`].

use laravel::console::{Console, clap};
use laravel::container::Registrar;

use super::tenant_convert::{ZeroDates, print, tenant, watched};
use crate::domain::Domain;
use crate::moves::{self, MoveOptions};
use crate::pool::ConnectionEngine;

/// Make a new, inactive tenant from the data, modules and settings of another one.
#[derive(clap::Parser)]
#[command(name = "tenant:copy")]
struct TenantCopy {
    /// The tenant to copy. It goes on working.
    from: String,
    /// The id of the new tenant.
    new: String,
    /// The domain of the new tenant.
    #[arg(long)]
    domain: String,
    /// The engine of the copy: mysql, mariadb, pgsql or sqlite. The original's when left out.
    #[arg(long)]
    to: Option<ConnectionEngine>,
    /// Check everything, change nothing.
    #[arg(long)]
    dry_run: bool,
    /// Also copy sessions, cache entries, queued jobs and login tokens.
    #[arg(long)]
    all_rows: bool,
    /// Also copy the original's stored files (its `files` folder on this server).
    #[arg(long)]
    with_files: bool,
    /// Leave this table as the migrations make it. May be repeated.
    #[arg(long = "skip-table")]
    skip_tables: Vec<String>,
    /// What to do with MySQL's zero dates (`0000-00-00`).
    #[arg(long, value_enum, default_value = "refuse")]
    zero_dates: ZeroDates,
}

#[laravel::console::command]
impl TenantCopy {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        crate::errorlog::about_tenant(&self.new);
        let (from, new) = (tenant(&self.from)?, tenant(&self.new)?);
        let domain = Domain::parse(&self.domain)
            .map_err(|error| laravel::Error::msg(format!("invalid domain: {error}")))?;
        super::tenant_domain::rules_with([])?
            .check(&new, &domain)
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        let options = MoveOptions {
            skip_tables: self.skip_tables,
            all_rows: self.all_rows,
            with_files: self.with_files,
            zero_dates_as_null: self.zero_dates == ZeroDates::Null,
            ..MoveOptions::default()
        };
        let to = self.to;
        if self.dry_run {
            let plan = watched(console, async |c| {
                moves::check_copy(&from, &new, &domain, to, &options, c).await
            })
            .await?;
            print(console, plan.lines());
            console.line("Dry run: nothing was changed.");
            return Ok(());
        }
        let done = watched(console, async |c| {
            moves::copy(&from, &new, &domain, to, &options, c).await
        })
        .await?;
        print(console, done.lines());
        Ok(())
    }
}

/// Registers `tenant:copy`.
pub fn register(app: &mut Registrar) {
    app.commands().add::<TenantCopy>();
}
