//! `POST /tests/api/operate`: one operation as a background job, one at a time per tenant.

use std::sync::Arc;

use laravel::http::{Request, Response};
use serde_json::{Value, json};

use super::{Act, backups, stores, without_folders};
use crate::backend::TenancyBackend;
use crate::central_console::call::not_found;
use crate::central_console::central::jobs::{self, failed};
use crate::central_console::central::tenants;
use crate::central_console::demo;
use crate::central_console::directory::ConsoleTenant;
use crate::central_console::state::{ConsoleState, query, state, unix_now};
use crate::maintenance::MaintenanceScope;
use crate::ops::admin::{CentralTenants, TenantAdmin, set_status};
use crate::ops::backup::BackupError;
use crate::ops::delete::{DEFAULT_GRACE_DAYS, cancel_deletion, schedule_deletion};
use crate::ops::maintenance::{MaintenanceChange, confirmation_for, select_scope};
use crate::ops::restore::RestoreRequest;
use crate::tenant::{TenantId, TenantStatus};

/// What the page asked for, decoded.
struct Asked {
    act: Act,
    scope: MaintenanceScope,
    confirm: String,
    message: Option<String>,
    retry_after: Option<u64>,
    file: String,
}

/// A query value with its percent escapes and plus signs decoded. Only the message and the typed
/// confirmation can hold any. A broken escape stays as it is.
fn decoded(value: &str) -> String {
    let mut out = Vec::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let escape = bytes
            .get(at + 1..at + 3)
            .and_then(|two| std::str::from_utf8(two).ok());
        match (
            bytes[at],
            escape.and_then(|two| u8::from_str_radix(two, 16).ok()),
        ) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 2;
            }
            (b'+', _) => out.push(b' '),
            (byte, _) => out.push(byte),
        }
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `POST /tests/api/operate?action=&tenant=|scope=all|central&confirm=&message=&retry_after=&file=`.
pub(in crate::central_console) async fn start(
    request: &Request,
    owner: &str,
) -> laravel::Result<Response> {
    let state = state().await?;
    let text = |name: &str| query(request, name).map(decoded).unwrap_or_default();
    let Some(act) = Act::parse(&text("action")) else {
        return Ok(not_found("there is no such operation"));
    };
    let named = tenants::named(&state, request).await?;
    let wide = text("scope");
    let scope = select_scope(
        named.as_ref().map(|t| t.id.as_str()),
        wide == "all",
        wide == "central",
    );
    let Ok(scope) = scope else {
        return Ok(not_found("name one tenant, or a scope"));
    };
    let asked = Asked {
        act,
        scope,
        confirm: text("confirm"),
        message: Some(text("message")).filter(|m| !m.trim().is_empty()),
        retry_after: text("retry_after").parse().ok(),
        file: text("file"),
    };
    Ok(jobs::spawn(state, owner, |state, _handle| async move {
        match run(&state, named, asked).await {
            Ok(said) => json!({ "status": "pass", "said": said }),
            Err(row) => row,
        }
    }))
}

/// A refusal or a failure as the job's row.
fn refused(reason: impl std::fmt::Display) -> Value {
    failed(&without_folders(&reason.to_string()))
}

/// A tool this machine does not have is not a failed operation of the crate.
fn backup_failed(error: BackupError) -> Value {
    match error {
        BackupError::ToolMissing(program) => json!({
            "status": "not_tested",
            "reason": without_folders(&format!("this needs {program} on the machine that runs the application")),
        }),
        other => refused(other),
    }
}

async fn run(
    state: &Arc<ConsoleState>,
    tenant: Option<ConsoleTenant>,
    asked: Asked,
) -> Result<String, Value> {
    let Some(tenant) = tenant else {
        return everyone(state, &asked).await;
    };
    // Decided again for every request, from the demo's own marks: never from the page or the name.
    let made_by_demo = demo::owns(&tenant.id).await;
    let allowed = asked.act.allowed(state.options.operations(), made_by_demo);
    allowed.map_err(refused)?;
    let lock = state.tenant_lock(&format!("operation:{}", tenant.id));
    let Ok(_one_at_a_time) = lock.try_lock() else {
        return Err(refused(format!(
            "another operation of {} is running",
            tenant.id
        )));
    };
    let id = TenantId::new(&tenant.id).map_err(refused)?;
    let said = one(&id, &tenant, &asked).await?;
    let text = format!("{} {}", asked.act.name(), said);
    state
        .live
        .event(&tenant.id, "operation", json!(true), 0.0, &text);
    Ok(said)
}

/// Maintenance of all tenants or of the central application: the only operations with that reach.
async fn everyone(state: &ConsoleState, asked: &Asked) -> Result<String, Value> {
    if !state.options.operations() {
        return Err(refused(
            "the application did not allow it: add `.with_tenant_operations()` to the console options, or use the command",
        ));
    }
    let who = confirmation_for(&asked.scope);
    match asked.act {
        Act::MaintenanceOn => {
            // The word is typed on the page, as `--confirm` is for the command.
            let (message, wait) = (asked.message.clone(), asked.retry_after);
            let change = stores::start(&asked.scope, message, wait, Some(&asked.confirm)).await;
            change
                .map(|c| started(c, &asked.scope.to_string()))
                .map_err(refused)
        }
        Act::MaintenanceOff => {
            let change = stores::end(&asked.scope).await.map_err(refused)?;
            Ok(ended(change, &asked.scope.to_string()))
        }
        _ => Err(refused(format!("this needs one tenant, not {who}"))),
    }
}

fn started(change: MaintenanceChange, who: &str) -> String {
    match change {
        MaintenanceChange::Updated => format!("The maintenance message of {who} is changed."),
        MaintenanceChange::Unchanged => {
            format!("Nothing changed: {who} was in maintenance with this message.")
        }
        _ => format!("Maintenance started for {who}."),
    }
}

fn ended(change: MaintenanceChange, who: &str) -> String {
    match change {
        MaintenanceChange::Unchanged => format!("Nothing changed: {who} was not in maintenance."),
        _ => format!("Maintenance ended for {who}."),
    }
}

async fn admin() -> Result<laravel::container::Inject<dyn TenantAdmin>, Value> {
    let admin = laravel::resolve::<dyn TenantAdmin>().await;
    admin.map_err(|_| refused("the application registered no `TenantAdmin`"))
}

async fn one(id: &TenantId, tenant: &ConsoleTenant, asked: &Asked) -> Result<String, Value> {
    match asked.act {
        Act::MaintenanceOn => {
            let (message, wait) = (asked.message.clone(), asked.retry_after);
            let change = stores::start(&asked.scope, message, wait, Some(id.as_str())).await;
            change.map(|c| started(c, id.as_str())).map_err(refused)
        }
        Act::MaintenanceOff => {
            let change = stores::end(&asked.scope).await.map_err(refused)?;
            Ok(ended(change, id.as_str()))
        }
        Act::Backup => {
            let report = backups::back_up(id.as_str(), unix_now())
                .await
                .map_err(backup_failed)?;
            Ok(format!("Saved {}.", name_of(&report.file)))
        }
        Act::Restore => {
            // An active tenant is restored live: the demo's tenants only, with a backup first.
            let mut request =
                RestoreRequest::new(id.as_str(), &asked.file).confirmed(&asked.confirm);
            request.live = tenant.status == "active";
            let report = backups::restore(&request).await.map_err(backup_failed)?;
            let before = report
                .pre_restore_backup
                .as_deref()
                .map(name_of)
                .unwrap_or_default();
            Ok(format!(
                "Restored {}. What was there before is in {before}.",
                name_of(&report.file)
            ))
        }
        Act::Activate => status(id, TenantStatus::Active).await,
        Act::Suspend => status(id, TenantStatus::Suspended).await,
        Act::Migrate => {
            let backend = laravel::resolve::<dyn TenancyBackend>().await;
            let backend =
                backend.map_err(|_| refused("the application registered no `TenancyBackend`"))?;
            let report = crate::ops::migrate_tenant(&*backend, &tenant.host, false)
                .await
                .map_err(refused)?;
            Ok(match report.before.len() - report.after.len() {
                0 => "There was nothing to migrate.".to_owned(),
                1 => "Ran 1 migration.".to_owned(),
                ran => format!("Ran {ran} migrations."),
            })
        }
        Act::Schedule => {
            let (admin, schedule) = (admin().await?, stores::schedule().await);
            let (confirm, days) = (Some(asked.confirm.as_str()), DEFAULT_GRACE_DAYS);
            schedule_deletion(&*admin, &*schedule, id.as_str(), confirm, days, unix_now())
                .await
                .map_err(refused)?;
            Ok(format!(
                "{id} may be deleted after {days} days. Nothing is deleted before \
                 `tenant:purge-due --execute` runs."
            ))
        }
        Act::Cancel => {
            let (admin, schedule) = (admin().await?, stores::schedule().await);
            let done = cancel_deletion(&*admin, &*schedule, id.as_str()).await;
            done.map_err(refused)?;
            Ok(format!("{id} is no longer scheduled for deletion."))
        }
    }
}

fn name_of(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

async fn status(id: &TenantId, wanted: TenantStatus) -> Result<String, Value> {
    let admin = admin().await?;
    let connection = stores::central().await;
    let central = CentralTenants {
        connection: &connection,
        database: admin.central_database(),
    };
    set_status(central, id.as_str(), wanted)
        .await
        .map_err(refused)?;
    let now = if wanted.is_servable() {
        "active"
    } else {
        "suspended"
    };
    Ok(if stores::forget_tenant(id).await {
        format!("{id} is {now}.")
    } else {
        format!("{id} is {now}. Running servers see it when their tenant cache ends.")
    })
}

#[cfg(test)]
mod tests;
