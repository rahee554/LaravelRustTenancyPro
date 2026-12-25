//! The tenant jobs the isolation tests dispatch. Each attempt writes one row to its default
//! connection, which `TenantJob` has pointed at the job's own tenant, and logs that it ran. The
//! attempt holds its place for a moment, so bodies of several tenants overlap, and it checks that
//! the default connection is still its own tenant's after that pause.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use laravel::context::get_hidden;
use laravel::db;
use laravel::queue::{IntoMiddleware, Queueable, job};
use laravel::task;
use laravel::time::ExactDuration;
use laravel_rust_tenancy_pro::queue::{TENANT_MARKER, TenantJob, tenant_unique_id};

/// One body invocation: the run it belongs to, the job, and the tenant its restored context named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body {
    pub run: String,
    pub job: String,
    pub tenant: String,
}

/// Every body invocation of this process, in the order they started.
static BODY_LOG: Mutex<Vec<Body>> = Mutex::new(Vec::new());

/// The bodies running right now, as (run, tenant).
static IN_FLIGHT: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Per run: the most distinct tenants whose bodies were in flight at the same moment.
static PEAK: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

/// A lock left poisoned by a panicking test still gives its data, so the logs stay readable.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The body invocations of one run.
pub fn body_log(run: &str) -> Vec<Body> {
    locked(&BODY_LOG)
        .iter()
        .filter(|body| body.run == run)
        .cloned()
        .collect()
}

/// The most distinct tenants whose bodies were in flight at the same moment in `run`.
pub fn peak_tenants(run: &str) -> usize {
    locked(&PEAK).get(run).copied().unwrap_or(0)
}

/// Holds one body's place in `IN_FLIGHT` and records the peak when it takes it.
struct Flight {
    run: String,
    tenant: String,
}

impl Flight {
    fn enter(run: &str, tenant: &str) -> Self {
        let distinct = {
            let mut in_flight = locked(&IN_FLIGHT);
            in_flight.push((run.to_owned(), tenant.to_owned()));
            in_flight
                .iter()
                .filter(|(r, _)| r.as_str() == run)
                .map(|(_, t)| t.as_str())
                .collect::<BTreeSet<_>>()
                .len()
        };
        let mut peak = locked(&PEAK);
        let entry = peak.entry(run.to_owned()).or_insert(0);
        *entry = (*entry).max(distinct);
        Self {
            run: run.to_owned(),
            tenant: tenant.to_owned(),
        }
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        let mut in_flight = locked(&IN_FLIGHT);
        if let Some(at) = in_flight
            .iter()
            .position(|(r, t)| r == &self.run && t == &self.tenant)
        {
            in_flight.remove(at);
        }
    }
}

/// Writes the job's row to the default connection, which is the tenant's own database.
async fn write(run: String, job: String, tenant: String) -> laravel::Result<()> {
    let conn = db::default_connection()?;
    db::query!(
        conn,
        "INSERT INTO notes (run_id, tenant_id, job_id) VALUES ({run}, {tenant}, {job})"
    )
    .statement()
    .await?;
    Ok(())
}

/// One attempt of a job. It logs the attempt, holds its place in flight across a pause, checks
/// that the default connection is still `tenant:<tenant>`, then writes the row. `fail_for` names
/// the tenant whose attempts fail: they fail after writing their row, so the row of each attempt
/// is in that tenant's database.
async fn attempt(run: String, job: String, fail_for: Option<&str>) -> laravel::Result<()> {
    let tenant = get_hidden::<String>(TENANT_MARKER).unwrap_or_default();
    locked(&BODY_LOG).push(Body {
        run: run.clone(),
        job: job.clone(),
        tenant: tenant.clone(),
    });
    let _flight = Flight::enter(&run, &tenant);

    let before = db::manager().default_connection_name();
    task::sleep(ExactDuration::from(Duration::from_millis(50))).await;
    let after = db::manager().default_connection_name();
    if before != after || after != format!("tenant:{tenant}") {
        return Err(laravel::Error::msg(
            "the default connection is not this job's tenant",
        ));
    }

    write(run, job, tenant.clone()).await?;
    if fail_for == Some(tenant.as_str()) {
        return Err(laravel::Error::msg("the job fails for this tenant"));
    }
    Ok(())
}

/// A job that always succeeds.
#[derive(Queueable)]
pub struct Record {
    pub run: String,
    pub job: String,
}

#[job(tries = 3, backoff = 0.seconds())]
impl Record {
    fn middleware(&self) -> impl IntoMiddleware {
        TenantJob
    }

    async fn handle(self) -> laravel::Result<()> {
        attempt(self.run, self.job, None).await
    }
}

/// A job that fails for one tenant (`fail_for`) and succeeds for every other.
#[derive(Queueable)]
pub struct Flaky {
    pub run: String,
    pub job: String,
    pub fail_for: String,
}

#[job(tries = 3, backoff = 0.seconds())]
impl Flaky {
    fn middleware(&self) -> impl IntoMiddleware {
        TenantJob
    }

    async fn handle(self) -> laravel::Result<()> {
        attempt(self.run, self.job, Some(self.fail_for.as_str())).await
    }
}

/// A job that is unique per tenant: `unique_id` is scoped by `tenant_unique_id`, so two tenants
/// with the same `key` do not share the lock.
#[derive(Queueable)]
pub struct Report {
    pub run: String,
    pub key: String,
}

#[job(tries = 2, backoff = 0.seconds(), unique_for = 1.hours())]
impl Report {
    fn middleware(&self) -> impl IntoMiddleware {
        TenantJob
    }

    fn unique_id(&self) -> String {
        tenant_unique_id(&self.key)
    }

    async fn handle(self) -> laravel::Result<()> {
        attempt(self.run, self.key, None).await
    }
}
