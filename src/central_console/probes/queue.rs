//! The tenant's stamp on a job and its restore, inside one request. The Workers test does the same
//! with a real queue connection and a worker process.

use laravel::db;
use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use super::database::{expected_database, open_database};
use crate::backend::BackendError;
use crate::central_console::directory::ConsoleEngine;
use crate::central_console::stats::Checks;
use crate::middleware::TenantContext;
use crate::pool::tenant_connection_name;
use crate::queue::{
    JobPolicy, JobRefusal, TenantLoader, TenantStamp, run_in_tenant, tenant_of_queue,
    tenant_queue_name,
};
use crate::scope::TenantScope;
use crate::tenant::{Tenant, TenantId};

async fn load(id: TenantId) -> Result<Option<Tenant>, BackendError> {
    let loader = laravel::resolve::<dyn TenantLoader>()
        .await
        .map_err(|e| BackendError::new(e.to_string()))?;
    loader.load(&id).await
}

/// The job: which tenant it runs for, and whether that tenant's own database is the open one.
async fn job(context: TenantContext) -> Result<(String, bool), String> {
    let scope = TenantScope::of(&context).map_err(|e| e.to_string())?;
    let conn = db::connection(&tenant_connection_name(&scope)).map_err(|e| e.to_string())?;
    let open = open_database(&conn).await.map_err(|e| e.to_string())?;
    let name = context.tenant().database.name.as_str();
    let expected = expected_database(ConsoleEngine::of(conn.driver()), name);
    let own = expected.eq_ignore_ascii_case(&open);
    Ok((scope.tenant_id().as_str().to_owned(), own))
}

/// `POST /probe/queue`.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = Probe::of(&request)?;
    if laravel::resolve::<dyn TenantLoader>().await.is_err() {
        return Ok(probe.skipped("the application registered no tenant loader"));
    }
    let mut checks = Checks::default();
    let queue = tenant_queue_name(&probe.scope);
    let back = tenant_of_queue(&queue);
    checks.add(
        "own_queue_name",
        back.as_ref().map(TenantId::as_str) == Some(probe.id.as_str()),
        queue.clone(),
    );
    let stamp = TenantStamp::from_context(probe.context);
    let policy = JobPolicy::default;
    let ran = run_in_tenant(Some(stamp.as_str()), policy(), load, job).await;
    checks.add(
        "job_runs_in_own_tenant",
        matches!(&ran, Ok(Ok((tenant, true))) if *tenant == probe.id),
        format!("{ran:?}"),
    );
    let none = run_in_tenant(None, policy(), load, job).await;
    checks.add(
        "missing_stamp_refused",
        matches!(none, Err(JobRefusal::MissingTenant)),
        "a job without a tenant",
    );
    let bad = run_in_tenant(Some("Not A Tenant!"), policy(), load, job).await;
    checks.add(
        "malformed_stamp_refused",
        matches!(bad, Err(JobRefusal::InvalidTenant)),
        "a job with a malformed tenant",
    );
    let ghost = run_in_tenant(Some("no-such-tenant-zz"), policy(), load, job).await;
    checks.add(
        "unknown_tenant_refused",
        matches!(ghost, Err(JobRefusal::UnknownTenant(..))),
        "a job of a tenant that does not exist",
    );
    Ok(probe.answer(checks, json!({ "queue": queue })))
}
