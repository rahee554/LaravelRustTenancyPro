//! Restore: what `tenant:restore <id> <file> --confirm=<id>` does, with a backup of the present
//! data first. Never `--live`, `--force`, `--no-backup` or `--allow-routines`.

use super::ItemContext;
use super::backup::named;
use crate::admin_console::tenant_port::{self, tenant_port};
use crate::admin_console::{audit_log, central, danger, registry};
use crate::backups;
use crate::ops::restore::{PreRestoreBackup, RestoreRequest};

const CHANGED: &str = "Nothing was restored: the tenant or this backup has changed since it was \
    confirmed. Look again and confirm what you see.";
const UNREADABLE: &str = "Nothing was restored: the tenant could not be read.";

fn unreadable(error: laravel::Error) -> String {
    audit_log::log_failure("restore", &error);
    UNREADABLE.to_owned()
}

pub(super) async fn run(ctx: &ItemContext) -> Result<String, String> {
    let id = ctx.target.as_str();
    let file = ctx.options.get("file").unwrap_or_default();
    let conn = central().map_err(unreadable)?;
    let tenant = registry::find(&conn, id).await.map_err(unreadable)?;
    let Some(tenant) = tenant else {
        return Err(CHANGED.to_owned());
    };
    let plan = danger::restore::plan(tenant, &file)
        .await
        .map_err(unreadable)?;
    let confirmed = ctx.options.get("seen");
    let Some(plan) = plan.filter(|p| p.blocked.is_none() && Some(&p.seen) == confirmed.as_ref())
    else {
        return Err(CHANGED.to_owned());
    };
    let port = tenant_port().await.map_err(unreadable)?;
    let port = port.ok_or_else(|| tenant_port::NONE.to_owned())?;
    let routines = backups::routines().map_err(|error| error.to_string())?;
    ctx.progress("Backing up the present data, then restoring.")
        .await;
    let request = RestoreRequest::new(id, &plan.file.name)
        .confirmed(id)
        .backup(Some(PreRestoreBackup::now(routines)));
    match backups::restore_scope_with(port.admin(), &request, false, ctx.stop.clone()).await {
        Ok(report) => {
            let before = report
                .pre_restore_backup
                .as_deref()
                .and_then(std::path::Path::file_name)
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mut words = format!(
                "Restored from {}. What was there before is in {before}. The tenant is still {}.",
                plan.file.name, plan.tenant.status
            );
            for more in [report.unchanged()]
                .into_iter()
                .chain(report.warnings.iter().map(String::as_str))
                .filter(|more| !more.is_empty())
            {
                words.push(' ');
                words.push_str(more);
            }
            Ok(named(id, &words).await)
        }
        Err(error) => Err(named(id, &error.to_string()).await),
    }
}
