//! The pending central migrations, through the application's own backend. Only the ones that were
//! shown: another list is confirmed again.

use super::ItemContext;
use crate::admin_console::danger;
use crate::backend::TenancyBackend;
use crate::plan::Target;

pub(super) async fn run(ctx: &ItemContext) -> Result<String, String> {
    let backend = laravel::resolve::<dyn TenancyBackend>()
        .await
        .map_err(|_| "The application registers no tenancy backend.".to_owned())?;
    let Some(plan) = danger::central::plan().await else {
        return Err("Nothing was run: the migrations could not be read.".to_owned());
    };
    if ctx.options.get("seen").as_deref() != Some(plan.seen.as_str()) {
        let words =
            "Nothing was run: the pending migrations have changed since this was confirmed.";
        return Err(words.to_owned());
    }
    ctx.progress("Running migrations.").await;
    backend
        .apply_migrations(&Target::Central, &plan.pending)
        .await
        .map_err(|error| error.to_string())?;
    Ok(format!("Migrations run: {}.", plan.pending.len()))
}
