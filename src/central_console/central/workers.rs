//! Real queue workers: every tenant's jobs go onto its own queue of a real queue connection
//! (database, and Redis when there is one), and a separate worker process of this same application
//! takes them. Checked: each job ran once, in its own tenant, with that tenant's own database
//! open, and a job of one tenant put on another tenant's queue was refused.

mod judge;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use laravel::http::{Request, Response};
use laravel::process::Process;
use laravel::time::ToSpan;
use serde_json::{Value, json};

use judge::{Sent, judge, read};

use super::jobs::{self, Handle, failed};
use super::tenants;
use crate::backend::BackendError;
use crate::central_console::directory::{ConsoleEngine, ConsoleTenant};
use crate::central_console::fixtures::NOT_ASKED;
use crate::central_console::job::{ConsoleJob, RESULT_DIR};
use crate::central_console::state::{ConsoleState, marker, query, state};
use crate::central_console::stats::{bounded, brief, round};
use crate::middleware::registered_engines;
use crate::queue::{
    JobPolicy, TenantJobRuntime, TenantLoader, run_in_tenant, stamp_dispatch, tenant_queue_name,
};
use crate::scope::TenantScope;
use crate::tenant::{Tenant, TenantId};

/// Tenants in one test, and jobs per tenant, at most.
const MAX_TENANTS: usize = 20;
const MAX_JOBS_EACH: usize = 50;
/// The worker process is ended after this.
const WORKER_SECONDS: i64 = 90;

/// `POST /tests/api/workers?jobs=&workers=`.
pub(crate) async fn start(request: &Request, owner: &str) -> laravel::Result<Response> {
    let each = bounded(query(request, "jobs"), 5, MAX_JOBS_EACH);
    let workers = bounded(query(request, "workers"), 4, 16);
    Ok(jobs::spawn(
        state().await?,
        owner,
        move |state, handle| async move {
            let one = state.tenant_lock("workers");
            let Ok(_only) = one.try_lock() else {
                return failed("another worker test is still running");
            };
            run(&state, &handle, each, workers).await
        },
    ))
}

fn not_tested(reason: impl Into<String>) -> Value {
    json!({ "status": "not_tested", "reason": reason.into(), "failures": [] })
}

/// The engine the application's queue worker opens tenant databases on by default.
async fn worker_engine() -> Result<ConsoleEngine, &'static str> {
    let runtime = laravel::resolve::<TenantJobRuntime>().await.map_err(
        |_| "the application registered no TenantJobRuntime, so its workers run no tenant jobs",
    )?;
    let kind = match runtime.engine() {
        Some(engine) => engine.kind(),
        None => registered_engines()
            .await
            .ok()
            .flatten()
            .ok_or("the application registered no tenant database engine for its workers")?
            .default_engine()
            .kind(),
    };
    Ok(ConsoleEngine::from(kind))
}

async fn run(state: &Arc<ConsoleState>, handle: &Handle, each: usize, workers: usize) -> Value {
    if state.options.fixtures().is_none() {
        return not_tested(NOT_ASKED);
    }
    let engine = match worker_engine().await {
        Ok(engine) => engine,
        Err(reason) => return not_tested(reason),
    };
    let all = tenants::all(state).await.unwrap_or_default();
    let (own, other): (Vec<_>, Vec<_>) = all
        .into_iter()
        .filter(tenants::servable)
        .partition(|t| t.engine == engine);
    let own: Vec<ConsoleTenant> = own.into_iter().take(MAX_TENANTS).collect();
    if own.len() < 2 {
        return not_tested("needs two active tenants on the engine the workers use");
    }
    let mut rows = Vec::new();
    for (kind, connection) in connections(state) {
        handle.progress(json!({ "now": kind }));
        let row = match connection {
            Err(reason) => json!({ "skipped": reason }),
            Ok(name) => one_connection(&name, &own, each, workers)
                .await
                .unwrap_or_else(|reason| json!({ "skipped": reason })),
        };
        let mut row = row;
        row["kind"] = json!(kind);
        rows.push(row);
    }
    let mut left_out: BTreeMap<&str, usize> = BTreeMap::new();
    for tenant in &other {
        *left_out.entry(tenant.engine.as_str()).or_default() += 1;
    }
    let left_out: Vec<Value> = left_out
        .iter()
        .map(|(engine, count)| {
            json!({
                "engine": engine, "tenants": count,
                "reason": "this test covers the tenants on the default engine of the application's workers, and these use another",
            })
        })
        .collect();
    let ran = rows.iter().filter(|r| r["checks"].is_array()).count();
    let bad = rows.iter().filter(|r| r["pass"] == false).count();
    json!({
        "status": if bad > 0 { "fail" } else if ran == 0 { "not_tested" } else { "pass" },
        "reason": if ran == 0 { rows.iter().find_map(|r| r["skipped"].as_str()) } else { None },
        "jobs_each": each, "tenants": own.len(), "workers": workers,
        "connections": rows, "left_out": left_out, "failures": [],
    })
}

type Found = (&'static str, Result<String, String>);

/// The queue connections to test: a database one and a Redis one, or why there is none.
fn connections(state: &ConsoleState) -> [Found; 2] {
    let all = &laravel::config().queue.connections;
    let of = |driver: &str| {
        let found = all.iter().find(|(_, queue)| queue.driver() == driver);
        found.map(|(name, _)| name.clone())
    };
    let database = super::super::demo::queue_connection().or_else(|| of("database"));
    let none = |driver: &str| format!("the application has no {driver} queue connection");
    let redis = if state.redis {
        of("redis").ok_or_else(|| none("Redis"))
    } else {
        Err("REDIS_URL is not set, so there is no Redis server to test".to_owned())
    };
    [
        ("database", database.ok_or_else(|| none("database"))),
        ("redis", redis),
    ]
}

async fn load(id: TenantId) -> Result<Option<Tenant>, BackendError> {
    let loader = laravel::resolve::<dyn TenantLoader>()
        .await
        .map_err(|e| BackendError::new(e.to_string()))?;
    loader.load(&id).await
}

/// Queues one job as `tenant`, on the queue of `queue_of` (its own, or another tenant's).
async fn dispatch(connection: &str, tenant: &str, queue: &str, job: u32) -> Result<(), String> {
    run_in_tenant(
        Some(tenant),
        JobPolicy::default(),
        load,
        |context| async move {
            stamp_dispatch(&context);
            laravel::queue::dispatch(ConsoleJob { job })
                .on_connection(connection)
                .on_queue(queue)
                .await
                .map(drop)
                .map_err(brief)
        },
    )
    .await
    .map_err(brief)?
}

async fn queue_of(tenant: &str) -> Result<String, String> {
    let named = |context| async move { TenantScope::of(&context).map(|s| tenant_queue_name(&s)) };
    run_in_tenant(Some(tenant), JobPolicy::default(), load, named)
        .await
        .map_err(brief)?
        .map_err(brief)
}

/// One test folder; dropping it removes it.
struct Results(PathBuf);

impl Results {
    fn new() -> Result<Self, String> {
        let name = format!("tenancy-pro-console-{}", marker("workers"));
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir).map_err(|e| e.kind().to_string())?;
        Ok(Self(dir))
    }
}

impl Drop for Results {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn one_connection(
    connection: &str,
    own: &[ConsoleTenant],
    each: usize,
    workers: usize,
) -> Result<Value, String> {
    let mut queues = Vec::new();
    for tenant in own {
        let queue = queue_of(&tenant.id).await?;
        let sizes = laravel::queue::manager().sizes(connection, &queue).await;
        let waiting = sizes.map_err(|e| format!("the queue did not answer: {}", brief(e)))?;
        if waiting.is_some_and(|sizes| sizes.total() > 0) {
            // The worker would run the application's own jobs too.
            return Err(format!(
                "the queue of {} already has jobs waiting",
                tenant.id
            ));
        }
        queues.push(queue);
    }
    let mut sent = Vec::new();
    // One job of each tenant in turn, so the worker's queues are mixed the whole time.
    for _ in 0..each {
        for (tenant, queue) in own.iter().zip(&queues) {
            let job = sent.len() as u32 + 1;
            dispatch(connection, &tenant.id, queue, job).await?;
            sent.push(Sent {
                job,
                tenant: tenant.clone(),
                misplaced: false,
            });
        }
    }
    let job = sent.len() as u32 + 1;
    dispatch(connection, &own[0].id, &queues[1], job).await?;
    sent.push(Sent {
        job,
        tenant: own[0].clone(),
        misplaced: true,
    });

    let results = Results::new()?;
    let worker = std::env::current_exe().map_err(|e| e.kind().to_string())?;
    let started = std::time::Instant::now();
    let mut command: Vec<String> = vec![worker.to_string_lossy().into_owned()];
    command.extend(["queue:work", connection, "--stop-when-empty"].map(str::to_owned));
    command.push(format!("--queue={}", queues.join(",")));
    command.push(format!("--concurrency={workers}"));
    command.push(format!("--max-time={}", WORKER_SECONDS - 10));
    let outcome = Process::new(command)
        .env(RESULT_DIR, &*results.0.to_string_lossy())
        .path(&laravel::config().app.base_path)
        .timeout(WORKER_SECONDS.seconds())
        .run()
        .await;
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let ended = match outcome {
        Ok(result) if result.successful() => Ok(()),
        Ok(result) => Err(format!(
            "the worker ended with code {:?}",
            result.exit_code()
        )),
        Err(error) => Err(brief(error)),
    };
    let lines = read(&results.0);
    let mut row = judge(&sent, &lines, ended);
    row["connection"] = json!(connection);
    row["seconds"] = json!(round(ms / 1000.0));
    Ok(row)
}

#[cfg(test)]
mod tests;
