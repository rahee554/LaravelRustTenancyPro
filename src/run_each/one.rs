//! One tenant of a run: load it, decide, lease its pool, run the task on its connection.

use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::FutureExt;
use laravel::db;

use super::nested::marked;
use super::task::TenantRun;
use super::{SkipReason, TaskFailure, TenantOutcome, TenantResult};
use crate::middleware::TenantContext;
use crate::pool::{PoolLease, ReadTime};
use crate::queue::{
    Denied, JobPolicy, TenantJobRuntime, TenantStamp, restore_tenant, stamp_dispatch,
};
use crate::scope::TenantScope;
use crate::tenancy::lend;
use crate::tenant::{TenantId, TenantStatus};

/// How often, and how long apart, a full pool budget is tried again (two seconds in all).
const BUSY_TRIES: u32 = 40;
const BUSY_PAUSE: Duration = Duration::from_millis(50);

pub(super) async fn run_one<F, Fut>(
    runtime: &TenantJobRuntime,
    application: Option<&laravel::Application>,
    id: TenantId,
    in_maintenance: bool,
    task: &F,
) -> TenantOutcome
where
    F: Fn(TenantRun) -> Fut,
    Fut: Future<Output = Result<(), TaskFailure>>,
{
    let output = Arc::new(Mutex::new(Vec::new()));
    let attempt = attempt(runtime, application, &id, in_maintenance, task, &output);
    let result = match AssertUnwindSafe(attempt).catch_unwind().await {
        Ok(result) => result,
        // The panic text is not repeated: it can hold anything.
        Err(_) => TenantResult::Failed("the task panicked".to_owned()),
    };
    let output = std::mem::take(&mut *output.lock().unwrap_or_else(PoisonError::into_inner));
    TenantOutcome {
        tenant: id,
        result,
        output,
    }
}

async fn attempt<F, Fut>(
    runtime: &TenantJobRuntime,
    application: Option<&laravel::Application>,
    id: &TenantId,
    in_maintenance: bool,
    task: &F,
    output: &Arc<Mutex<Vec<String>>>,
) -> TenantResult
where
    F: Fn(TenantRun) -> Fut,
    Fut: Future<Output = Result<(), TaskFailure>>,
{
    let failed = |message: &str| TenantResult::Failed(message.to_owned());
    let (loaded, read) = ReadTime::of(|| runtime.loader().load(id)).await;
    let tenant = match loaded {
        Ok(Some(tenant)) => tenant,
        Ok(None) => return failed("unknown tenant"),
        Err(error) => {
            let cause = laravel::Error::msg(error.to_string());
            crate::errorlog::for_tenant(id.as_str(), || laravel::report(cause));
            return failed("the tenant could not be loaded");
        }
    };
    let skip = match tenant.status {
        TenantStatus::Active => in_maintenance.then_some(SkipReason::Maintenance),
        TenantStatus::Inactive => Some(SkipReason::Inactive),
        TenantStatus::Suspended => Some(SkipReason::Suspended),
        TenantStatus::Blocked => Some(SkipReason::Blocked),
    };
    if let Some(reason) = skip {
        return TenantResult::Skipped(reason);
    }
    let Ok(stamp) = TenantStamp::from_payload(Some(id.as_str())) else {
        return failed("unknown tenant");
    };
    // The resolution path checks the id and the status of what the loader returned.
    let restored = restore_tenant(&stamp, JobPolicy::default(), |_| async move {
        Ok::<_, ()>(Some(tenant))
    })
    .await;
    let Ok(context) = restored else {
        return failed("unknown tenant");
    };
    let context = context.read_at(read);
    let lease = match lease(runtime, &context).await {
        Ok(lease) => Arc::new(lease),
        Err(message) => return failed(message),
    };
    let Ok(scope) = TenantScope::of(&context) else {
        return failed("the tenant is not available");
    };
    let connection = lease.connection_name().to_owned();
    let run = TenantRun::new(
        context.clone(),
        scope,
        connection.clone(),
        Arc::clone(output),
    );
    // `task` is called inside the scope: what it does before it returns its future must already see
    // the tenant's connection, never the caller's.
    let work = marked(async move { task(run).await });
    let outcome = match application {
        // A context of its own, so this tenant's marker cannot reach another tenant's jobs.
        Some(application) => {
            application
                .scope(async || {
                    stamp_dispatch(&context);
                    lend(&lease);
                    db::using_connection(connection, work).await
                })
                .await
        }
        None => db::using_connection(connection, work).await,
    };
    drop(lease);
    match outcome {
        Ok(()) => TenantResult::Ok,
        Err(failure) => {
            if let Some(cause) = failure.cause {
                crate::errorlog::for_tenant(id.as_str(), || laravel::report(cause));
            }
            TenantResult::Failed(failure.message)
        }
    }
}

/// The tenant's pool, waiting a moment when other work has the budget full.
pub(crate) async fn lease(
    runtime: &TenantJobRuntime,
    context: &TenantContext,
) -> Result<PoolLease, &'static str> {
    let mut tries = 0;
    loop {
        match runtime.lease_context(context).await {
            Ok(lease) => return Ok(lease),
            Err(Denied::Busy) if tries < BUSY_TRIES => {
                tries += 1;
                laravel::task::sleep(BUSY_PAUSE).await;
            }
            Err(Denied::Busy) => return Err("tenant connections are busy"),
            Err(Denied::Unavailable(message)) => return Err(message),
            Err(Denied::Refused(_)) => return Err("the tenant is not available"),
        }
    }
}
