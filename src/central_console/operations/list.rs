//! What the page shows about each tenant before anything is changed. Reads only.

use laravel::http::{IntoResponse, Json, Request, Response};
use serde_json::{Map, Value, json};

use super::{Act, backups, stores};
use crate::backend::TenancyBackend;
use crate::central_console::call::not_found;
use crate::central_console::central::client::Target;
use crate::central_console::central::tenants;
use crate::central_console::demo;
use crate::central_console::directory::ConsoleTenant;
use crate::central_console::state::{ConsoleState, state};
use crate::maintenance::{MaintenanceScope, MaintenanceState};
use crate::tenant::TenantId;

fn entry(state: Option<&MaintenanceState>) -> Value {
    state.map_or(Value::Null, |s| {
        json!({ "message": s.message, "retry_after": s.retry_after_seconds, "since": s.started_at })
    })
}

/// `GET /tests/api/operations`: every tenant's status, maintenance and scheduled deletion.
pub(in crate::central_console) async fn show(_request: &Request) -> laravel::Result<Json<Value>> {
    let state = state().await?;
    let maintenance = stores::maintenance().await;
    let deletions = stores::deletions().await;
    let mut rows = Vec::new();
    for tenant in tenants::all(&state).await? {
        let id = TenantId::new(&tenant.id).ok();
        let own = maintenance.as_ref().ok().zip(id.clone());
        let own = own.and_then(|(all, id)| entry_of(all.get(&MaintenanceScope::Tenant(id))));
        let newest = match &id {
            Some(id) => backups::stored(id)
                .await
                .ok()
                .and_then(|list| list.first().cloned()),
            None => None,
        };
        rows.push(json!({
            "id": tenant.id, "engine": tenant.engine, "status": tenant.status, "host": tenant.host,
            "maintenance": own,
            "delete_after": deletions.as_ref().ok().and_then(|due| due.get(&tenant.id)),
            "last_backup": newest,
        }));
    }
    // A central database without the crate's tables: said, not shown as "no maintenance".
    let problems: Vec<String> = [maintenance.as_ref().err(), deletions.as_ref().err()]
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let scope =
        |scope: MaintenanceScope| entry(maintenance.as_ref().ok().and_then(|all| all.get(&scope)));
    Ok(Json(json!({
        "tenants": rows,
        "all": scope(MaintenanceScope::AllTenants),
        "central": scope(MaintenanceScope::Central),
        "allowed": state.options.operations(),
        "demo": demo::state().await.is_some(),
        "problems": problems,
    })))
}

fn entry_of(state: Option<&MaintenanceState>) -> Option<Value> {
    state.map(|s| entry(Some(s)))
}

/// `GET /tests/api/operations/tenant?tenant=`: the slower facts of one tenant, and what the page may do.
pub(in crate::central_console) async fn tenant(request: &Request) -> laravel::Result<Response> {
    let state = state().await?;
    let Some(tenant) = tenants::named(&state, request).await? else {
        return Ok(not_found("there is no tenant with this id"));
    };
    let id = TenantId::new(&tenant.id).map_err(|e| laravel::Error::msg(e.to_string()))?;
    let made_by_demo = demo::owns(&tenant.id).await;
    let mut acts = Map::new();
    for act in Act::ALL {
        let refused = act.allowed(state.options.operations(), made_by_demo).err();
        acts.insert(
            act.name().to_owned(),
            json!({ "refused": refused, "command": act.command(&tenant.id, &tenant.host) }),
        );
    }
    let (list, backups_problem) = match backups::stored(&id).await {
        Ok(list) => (list, None),
        Err(problem) => (Vec::new(), Some(super::without_folders(&problem))),
    };
    let (pending, pending_problem) = match pending(&tenant).await {
        Ok(names) => (Some(names), None),
        Err(problem) => (None, Some(super::without_folders(&problem))),
    };
    Ok(Json(json!({
        "id": tenant.id,
        "made_by_demo": made_by_demo,
        "bytes": size(&state, Target::of(request), &tenant).await,
        "pending_migrations": pending,
        "pending_problem": pending_problem,
        "backups": list,
        "backups_problem": backups_problem,
        "acts": acts,
        "purge_command": "tenant:purge-due --execute",
    }))
    .into_response())
}

/// The names of the migrations this tenant does not have yet.
async fn pending(tenant: &ConsoleTenant) -> Result<Vec<String>, String> {
    let backend = laravel::resolve::<dyn TenancyBackend>().await;
    let backend =
        backend.map_err(|_| "the application registered no `TenancyBackend`".to_owned())?;
    let found = crate::ops::check(&*backend, Some(&tenant.host)).await;
    let found = found.map_err(|e| e.to_string())?;
    Ok(found
        .into_iter()
        .flat_map(|entry| entry.migrations.pending)
        .collect())
}

/// The size of the tenant's database, which only the tenant's own connection can read. `null` for
/// a tenant that answers no requests now.
async fn size(state: &ConsoleState, target: Target, tenant: &ConsoleTenant) -> Value {
    if !tenants::servable(tenant) {
        return Value::Null;
    }
    let path = format!("{}/size", state.probes.api);
    let reply = target.get(&tenant.host, &path, &[]).await;
    reply.field("bytes").cloned().unwrap_or(Value::Null)
}
