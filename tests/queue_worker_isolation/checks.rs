//! Shared checks and reports for the phases: the expectations of a phase, the row and body-log
//! assertions, the drained-queue check and the measured numbers.

use std::collections::BTreeMap;

use laravel::Application;
use laravel::db;

use super::jobs::body_log;
use super::support::{Fixture, notes, waiting};

/// Workers the load phase (`phases::load`) starts at the same time, each with `CONCURRENCY` jobs in flight.
pub const WORKERS: usize = 4;
pub const CONCURRENCY: u16 = 2;

/// The `(tenant, job)` expectations of a phase, by tenant.
pub type Expected = BTreeMap<String, Vec<String>>;

pub fn expect(map: &mut Expected, tenant: &str, job: String) {
    map.entry(tenant.to_owned()).or_default().push(job);
}

pub fn expected_of(map: &Expected, tenant: &str) -> Vec<String> {
    map.get(tenant).cloned().unwrap_or_default()
}

/// Every row of `tenant` is its own, and the jobs in it are exactly `expected`, each once.
pub async fn assert_rows(app: &Application, fx: &Fixture, tenant: &str, expected: &[String]) {
    let rows = notes(app, fx, &Fixture::probe(tenant)).await;
    for (row_tenant, job) in &rows {
        assert_eq!(
            row_tenant.as_str(),
            tenant,
            "job {job} is in {tenant}'s database but names tenant {row_tenant}"
        );
    }
    let mut got: Vec<&str> = rows.iter().map(|(_, job)| job.as_str()).collect();
    got.sort_unstable();
    let mut want: Vec<&str> = expected.iter().map(String::as_str).collect();
    want.sort_unstable();
    assert_eq!(got, want, "rows in {tenant}'s database");
}

/// Each expected job ran exactly once in the run's body log, and nothing else did.
pub fn assert_ran_once(fx: &Fixture, expected: &[String]) {
    let log = body_log(&fx.run);
    assert_eq!(log.len(), expected.len(), "body runs of run {}", fx.run);
    let mut runs: BTreeMap<&str, usize> = BTreeMap::new();
    for body in &log {
        *runs.entry(body.job.as_str()).or_default() += 1;
    }
    for job in expected {
        assert_eq!(
            runs.get(job.as_str()).copied(),
            Some(1),
            "job {job} did not run exactly once"
        );
    }
}

/// Nothing reached the central database, and every queue here is drained.
pub async fn assert_drained(app: &Application, fx: &Fixture, queues: &[String]) {
    let central = notes(app, fx, "central").await;
    assert!(
        central.is_empty(),
        "jobs wrote to the central database: {central:?}"
    );
    for queue in queues {
        assert_eq!(waiting(app, fx, queue).await, 0, "{queue} still holds jobs");
    }
}

/// The queue of every tenant of `fx`, in tenant order.
pub async fn queues(fx: &Fixture) -> Vec<String> {
    queues_for(fx, &fx.tenants).await
}

/// The queues of `tenants`, in the same order.
pub async fn queues_for(fx: &Fixture, tenants: &[String]) -> Vec<String> {
    let mut names = Vec::with_capacity(tenants.len());
    for tenant in tenants {
        names.push(fx.queue_of(tenant).await);
    }
    names
}

pub fn report(label: &str, fx: &Fixture, jobs: usize, seconds: f64, dispatch_seconds: f64) {
    let rate = if seconds > 0.0 {
        jobs as f64 / seconds
    } else {
        0.0
    };
    println!(
        "queue_worker_isolation kind={:?} phase={label} tenants={} workers={WORKERS} concurrency={CONCURRENCY} jobs={jobs} run_seconds={seconds:.2} jobs_per_second={rate:.0} dispatch_seconds={dispatch_seconds:.2}",
        fx.kind,
        fx.tenants.len(),
    );
}

/// The payloads of this run's records in the central `failed_jobs` table. The run's name is in
/// every payload, so only this run's records match.
pub async fn failed_payloads(app: &Application, fx: &Fixture) -> Vec<String> {
    let pattern = format!("%{}%", fx.run);
    app.scope(async move || {
        let conn = db::connection("central").expect("the central connection");
        let rows = db::query!(
            conn,
            "SELECT payload FROM failed_jobs WHERE payload LIKE {pattern}"
        )
        .select()
        .await
        .expect("read failed_jobs");
        rows.iter()
            .map(|row| row.try_get::<String>("payload").expect("payload"))
            .collect()
    })
    .await
}
