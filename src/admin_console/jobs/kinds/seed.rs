//! Default data of one tenant: every enabled module that lacks it, or the one in option `module`.

use super::ItemContext;
use crate::commands::tenant_seed::by_id::{SeedFailure, seed_tenant};

fn added(modules: &[String]) -> String {
    if modules.is_empty() {
        String::new()
    } else {
        format!("Default data added: {}. ", modules.join(", "))
    }
}

pub(super) async fn run(ctx: &ItemContext) -> Result<String, String> {
    ctx.progress("Adding default data.").await;
    let only = ctx.options.get("module");
    match seed_tenant(&ctx.target, only.as_deref(), &ctx.stop).await {
        Ok(done) if done.added.is_empty() => Ok("Nothing to add.".to_owned()),
        Ok(done) => Ok(added(&done.added).trim_end().to_owned()),
        Err(SeedFailure {
            added: before,
            words,
        }) => Err(format!("{}{words}", added(&before))),
    }
}
