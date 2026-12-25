//! Check now: the same look the pages take, stored for the lists.

use crate::admin_console::{audit_log, central, checker, now};

use super::ItemContext;

pub(super) async fn run(ctx: &ItemContext) -> Result<String, String> {
    ctx.progress("Reading the database.").await;
    let checked = async { checker::check(&central()?, &ctx.target, now()).await };
    let facts = checked.await.map_err(|error| {
        audit_log::log_failure("check", &error);
        "The result could not be stored. Look at the server's log.".to_owned()
    })?;
    if let Some(problem) = facts.problem {
        return Err(problem);
    }
    Ok(match facts.pending {
        Some(0) => "Reachable, no pending migrations.".to_owned(),
        Some(count) => format!("Reachable, pending migrations: {count}."),
        None => "Reachable. Its migrations could not be read.".to_owned(),
    })
}
