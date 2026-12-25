//! Back up now: what `tenant:backup --scope=<scope>` does.

use super::ItemContext;
use crate::backups::list;
use crate::ops::backup::BackupScope;
use crate::tenant::TenantId;

pub(super) async fn run(ctx: &ItemContext) -> Result<String, String> {
    // The form was checked before the job was stored.
    let scope = match ctx.options.get("scope") {
        None => Some(BackupScope::default()),
        Some(asked) => BackupScope::parse(&asked),
    };
    let Some(scope) = scope else {
        return Err("Nothing was backed up: it was not said what to back up.".to_owned());
    };
    ctx.progress("Writing the backup.").await;
    let done = crate::backups::backup_scope(&ctx.target, scope, ctx.stop.clone()).await;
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
