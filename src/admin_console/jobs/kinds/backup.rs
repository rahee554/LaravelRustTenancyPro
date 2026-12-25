//! Back up now: what `tenant:backup` does.

use super::ItemContext;
use crate::backups::list;
use crate::tenant::TenantId;

pub(super) async fn run(ctx: &ItemContext) -> Result<String, String> {
    ctx.progress("Writing the backup.").await;
    let done = crate::backups::backup(&ctx.target, ctx.stop.clone()).await;
    let words = match &done {
        Ok(report) => report.lines().join(" "),
        Err(error) => error.to_string(),
    };
    let words = named(&ctx.target, &words).await;
    done.map(|_| words.clone()).map_err(|_| words)
}

/// `text` with file names in the place of the server's paths.
pub(super) async fn named(tenant: &str, text: &str) -> String {
    match TenantId::new(tenant) {
        Ok(id) => list::without_folder(&id, text).await,
        Err(_) => text.to_owned(),
    }
}
