//! Migrate now: the pending tenant migrations, through the application's own backend as
//! `tenant:migrate` runs them.

use crate::backend::TenancyBackend;
use crate::ops::pending_of;
use crate::plan::Target;

use super::{ItemContext, backup};

pub(super) async fn run(ctx: &ItemContext) -> Result<String, String> {
    let backend = laravel::resolve::<dyn TenancyBackend>()
        .await
        .map_err(|_| "The application registers no tenancy backend.".to_owned())?;
    let target = Target::Tenant(ctx.target.clone());
    let pending = pending_of(&*backend, &target)
        .await
        .map_err(|error| error.to_string())?
        .pending;
    if pending.is_empty() {
        return Ok("Nothing to run.".to_owned());
    }
    let mut saved = String::new();
    if ctx.options.flag("backup") {
        // No backup, no migration.
        saved = backup::run(ctx)
            .await
            .map_err(|why| format!("Not migrated, the backup failed: {why}"))?;
        saved.push(' ');
    }
    if ctx.stop.is_stopped() {
        return Err(format!("{saved}Cancelled before migrating."));
    }
    ctx.progress("Running migrations.").await;
    backend
        .apply_migrations(&target, &pending)
        .await
        .map_err(|error| format!("{saved}{error}"))?;
    Ok(format!("{saved}Migrations run: {}.", pending.len()))
}
