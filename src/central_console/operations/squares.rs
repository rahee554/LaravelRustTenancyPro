//! Two squares of the board that do a whole operation on a tenant and check what became of it and
//! of another tenant. Both run one tenant at a time, because the other tenant must not be in
//! maintenance or half restored while it is looked at, and both put everything back.

use serde_json::Value;

use super::{Act, backups, stores};
use crate::central_console::central::client::Reply;
use crate::central_console::central::ops::{Ctx, Outcome, skipped};
use crate::central_console::demo;
use crate::central_console::state::{marker, unix_now};
use crate::central_console::stats::Checks;
use crate::maintenance::MaintenanceScope;
use crate::ops::backup::BackupError;
use crate::ops::restore::{PreRestoreBackup, RestoreRequest};
use crate::tenant::TenantId;

const MAINTENANCE: &str = "maintenance";
const BACKUP: &str = "backup";

/// The `Retry-After` the maintenance square asks for, so it can be told from any other 503.
const RETRY_AFTER: u64 = 47;

pub(in crate::central_console) fn is_square(name: &str) -> bool {
    [MAINTENANCE, BACKUP].contains(&name)
}

pub(in crate::central_console) async fn square(name: &str, ctx: &Ctx) -> Outcome {
    let id = &ctx.tenant.id;
    let made_by_demo = demo::owns(id).await;
    let act = if name == BACKUP {
        Act::Restore
    } else {
        Act::MaintenanceOn
    };
    if let Err(reason) = act.allowed(ctx.state.options.operations(), made_by_demo) {
        return Outcome::skipped(reason);
    }
    if ctx.peer.id == *id {
        return Outcome::skipped("this test needs a second active tenant");
    }
    let Ok(tenant) = TenantId::new(id) else {
        return Outcome::skipped("the tenant's id is not valid");
    };
    let one_at_a_time = ctx.state.tenant_lock("operation squares");
    let _squares = one_at_a_time.lock().await;
    let lock = ctx.state.tenant_lock(&format!("operation:{id}"));
    let _operations = lock.lock().await;
    let began = std::time::Instant::now();
    let checks = match name {
        BACKUP => backup(ctx).await,
        _ => maintenance(ctx, tenant).await,
    };
    match checks {
        Ok(checks) => Outcome::of(began.elapsed().as_secs_f64() * 1000.0, checks),
        Err(reason) => Outcome::skipped(reason),
    }
}

async fn identity(ctx: &Ctx, host: &str) -> Reply {
    ctx.target.get(host, &ctx.probe("identity"), &[]).await
}

/// `Err` is why it cannot be tested now.
async fn maintenance(ctx: &Ctx, tenant: TenantId) -> Result<Checks, String> {
    let entries = stores::maintenance()
        .await
        .map_err(|e| format!("the maintenance table cannot be read: {e}"))?;
    let everyone = entries.get(&MaintenanceScope::AllTenants).is_some();
    let scope = MaintenanceScope::Tenant(tenant);
    if everyone || entries.get(&scope).is_some() {
        return Err("this tenant is in maintenance already; end that first".to_owned());
    }
    let id = &ctx.tenant.id;
    let mut checks = Checks::default();
    let message = format!("Console test {}", marker(id));
    let started = stores::start(&scope, Some(message.clone()), Some(RETRY_AFTER), Some(id)).await;
    checks.add("maintenance_started", started.is_ok(), said(&started));
    if started.is_ok() {
        let own = identity(ctx, &ctx.tenant.host).await;
        checks.add(
            "own_pages_answer_503",
            own.status == 503,
            format!("HTTP {}", own.status),
        );
        checks.add(
            "own_message_shown",
            own.text.contains(&message),
            own.snippet(),
        );
        checks.add(
            "retry_time_sent",
            own.retry_after.as_deref() == Some("47"),
            format!(
                "Retry-After {}",
                own.retry_after.as_deref().unwrap_or("missing")
            ),
        );
        let peer = identity(ctx, &ctx.peer.host).await;
        checks.add(
            "other_tenant_still_answers",
            peer.status == 200 && peer.text_of("tenant") == ctx.peer.id,
            format!("{}: HTTP {}", ctx.peer.id, peer.status),
        );
    }
    // Also after a failed start: it may have saved the entry before it failed.
    let ended = stores::end(&scope).await;
    checks.add("maintenance_ended", ended.is_ok(), said(&ended));
    let after = identity(ctx, &ctx.tenant.host).await;
    checks.add(
        "answers_again",
        after.status == 200 && after.text_of("tenant") == id,
        format!("HTTP {}", after.status),
    );
    Ok(checks)
}

fn said<T>(result: &Result<T, String>) -> String {
    result.as_ref().err().cloned().unwrap_or_default()
}

async fn keep(ctx: &Ctx, host: &str, value: &str) -> Reply {
    ctx.target
        .post(host, &ctx.probe(&format!("kept?v={value}")), &[])
        .await
}

async fn kept(ctx: &Ctx, host: &str) -> String {
    let reply = ctx.target.get(host, &ctx.probe("kept"), &[]).await;
    match reply.field("value") {
        Some(Value::String(value)) => value.clone(),
        _ => format!("nothing (HTTP {})", reply.status),
    }
}

/// `Err` is why it cannot be tested here.
async fn backup(ctx: &Ctx) -> Result<Checks, String> {
    let (id, host, peer) = (&ctx.tenant.id, &ctx.tenant.host, &ctx.peer);
    let (before, after, theirs) = (marker(id), marker(id), marker(&peer.id));
    let saved = keep(ctx, host, &before).await;
    if let Some(reason) = skipped(&saved) {
        return Err(reason);
    }
    let mut checks = Checks::default();
    checks.add(
        "row_saved",
        saved.status == 200,
        format!("HTTP {}", saved.status),
    );
    let other = keep(ctx, &peer.host, &theirs).await;
    checks.add(
        "other_tenant_row_saved",
        other.status == 200,
        format!("HTTP {}", other.status),
    );

    let at = unix_now();
    let mut made = Vec::new();
    let outcome = back_up_change_restore(ctx, at, (&before, &after), &mut checks, &mut made).await;
    if outcome.is_ok() {
        let theirs_now = kept(ctx, &peer.host).await;
        checks.add(
            "other_tenant_unchanged",
            theirs_now == theirs,
            format!("{}: {theirs_now}", peer.id),
        );
    }
    // Always, whatever the steps above gave.
    let cleaned = backups::forget(&made);
    checks.add("test_backups_removed", cleaned.is_ok(), said(&cleaned));
    keep(ctx, host, "").await;
    keep(ctx, &peer.host, "").await;
    outcome.map(|()| checks)
}

/// The steps between the saved row and the clean-up. `Err`: a tool is missing, so nothing was
/// tested. `made` gets every backup file it wrote.
async fn back_up_change_restore(
    ctx: &Ctx,
    at: u64,
    (before, after): (&str, &str),
    checks: &mut Checks,
    made: &mut Vec<std::path::PathBuf>,
) -> Result<(), String> {
    let (id, host) = (&ctx.tenant.id, &ctx.tenant.host);
    let report = match backups::back_up(id, at).await {
        Ok(report) => report,
        Err(error) => return failed_step(checks, "backup_made", error),
    };
    made.push(report.file.clone());
    let file = report
        .file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    checks.add("backup_made", true, file.as_str());
    keep(ctx, host, after).await;
    let changed = kept(ctx, host).await;
    checks.add("row_changed", changed == after, changed);
    // The tenant stays active, as a real one would, so the restore takes a backup first.
    let mut request = RestoreRequest::new(id, &file).confirmed(id);
    request.live = true;
    request.backup = Some(PreRestoreBackup {
        routines: false,
        unix_secs: at + 1,
    });
    match backups::restore(&request).await {
        Ok(report) => made.extend(report.pre_restore_backup),
        Err(error) => {
            // The only copy of the earlier data when it could not be put back: that one stays.
            if matches!(error, BackupError::NotRestored { .. }) {
                made.extend(error.pre_restore_backup().map(std::path::Path::to_path_buf));
            }
            return failed_step(checks, "restored", error);
        }
    }
    checks.add("restored", true, "");
    let value = kept(ctx, host).await;
    checks.add("old_value_is_back", value == before, value);
    Ok(())
}

fn failed_step(checks: &mut Checks, name: &str, error: BackupError) -> Result<(), String> {
    if let BackupError::ToolMissing(program) = &error {
        return Err(super::without_folders(&format!(
            "this needs {program} on the machine that runs the application"
        )));
    }
    checks.add(name, false, super::without_folders(&error.to_string()));
    Ok(())
}
