//! The five phases every backend runs: load, queue separation, refusals, a failing tenant and
//! unique ids. Each asserts; a failure panics and names the case.

use std::time::Instant;

use laravel::Application;
use laravel::task;
use laravel_rust_tenancy_pro::tenant::TenantStatus;

use super::checks::{
    CONCURRENCY, Expected, WORKERS, assert_drained, assert_ran_once, assert_rows, expect,
    expected_of, failed_payloads, queues, queues_for, report,
};
use super::jobs::{Flaky, Record, Report, body_log, peak_tenants};
use super::support::{
    Fixture, REGISTRY, dispatch_as, dispatch_unstamped, unique_id_as, waiting, work,
};

/// Jobs each tenant dispatches in the load phase.
const PER_TENANT: usize = 40;

/// Many jobs from every tenant, several workers at once: every job runs once, in its own
/// tenant's database, and nothing reaches the central database.
pub async fn load(app: &Application, fx: &Fixture) {
    let mut expected = Expected::new();
    let dispatching = Instant::now();
    for tenant in &fx.tenants {
        for k in 0..PER_TENANT {
            let job = format!("{tenant}-{k:03}");
            let record = Record {
                run: fx.run.clone(),
                job: job.clone(),
            };
            let pushed = dispatch_as(app, fx, tenant, record, None)
                .await
                .expect("dispatch");
            assert!(pushed, "{job} was not pushed");
            expect(&mut expected, tenant, job);
        }
    }
    let dispatch_seconds = dispatching.elapsed().as_secs_f64();

    let queues = queues(fx).await;
    let running = Instant::now();
    // Each worker starts on another tenant's queue, so different tenants run side by side from the
    // first job on. All of them serve every queue.
    let [a, b, c, d] = [0, 1, 2, 3].map(|first| {
        let mut own = queues.clone();
        own.rotate_left(first * queues.len() / WORKERS);
        own
    });
    task::join!(
        work(app, fx, &a, CONCURRENCY),
        work(app, fx, &b, CONCURRENCY),
        work(app, fx, &c, CONCURRENCY),
        work(app, fx, &d, CONCURRENCY),
    );
    let run_seconds = running.elapsed().as_secs_f64();

    let all: Vec<String> = expected.values().flatten().cloned().collect();
    report("load", fx, all.len(), run_seconds, dispatch_seconds);
    assert_ran_once(fx, &all);
    // Bodies of two tenants must have been in flight at the same moment, or the jobs ran one
    // after another and a process-wide default connection would go unnoticed.
    let peak = peak_tenants(&fx.run);
    assert!(
        peak >= 2,
        "bodies of at least two tenants never overlapped (peak {peak})"
    );
    for tenant in &fx.tenants {
        assert_rows(app, fx, tenant, &expected_of(&expected, tenant)).await;
    }
    assert_drained(app, fx, &queues).await;
}

/// A worker on one tenant's queue runs only that tenant's jobs and leaves the others waiting.
pub async fn separation(app: &Application, fx: &Fixture) {
    let [a, b, c] = [
        fx.tenants[0].clone(),
        fx.tenants[1].clone(),
        fx.tenants[2].clone(),
    ];
    let mut expected = Expected::new();
    for tenant in [&a, &b, &c] {
        for k in 0..3 {
            let job = format!("sep-{tenant}-{k}");
            let record = Record {
                run: fx.run.clone(),
                job: job.clone(),
            };
            assert!(
                dispatch_as(app, fx, tenant, record, None)
                    .await
                    .expect("dispatch")
            );
            expect(&mut expected, tenant, job);
        }
    }
    let (qa, qb, qc) = (
        fx.queue_of(&a).await,
        fx.queue_of(&b).await,
        fx.queue_of(&c).await,
    );
    assert_eq!(
        waiting(app, fx, &qa).await,
        3,
        "A's queue before any worker"
    );

    work(app, fx, std::slice::from_ref(&qa), 2).await;
    assert_rows(app, fx, &a, &expected_of(&expected, &a)).await;
    assert_rows(app, fx, &b, &[]).await;
    assert_rows(app, fx, &c, &[]).await;
    assert_eq!(waiting(app, fx, &qa).await, 0, "A's queue after its worker");
    assert_eq!(
        waiting(app, fx, &qb).await,
        3,
        "B's jobs wait while only A's worker ran"
    );
    assert_eq!(
        waiting(app, fx, &qc).await,
        3,
        "C's jobs wait while only A's worker ran"
    );

    work(app, fx, std::slice::from_ref(&qb), 1).await;
    assert_rows(app, fx, &b, &expected_of(&expected, &b)).await;
    assert_rows(app, fx, &c, &[]).await;
    assert_eq!(
        waiting(app, fx, &qc).await,
        3,
        "C's jobs wait while only B's worker ran"
    );

    work(app, fx, std::slice::from_ref(&qc), 1).await;
    let all: Vec<String> = expected.values().flatten().cloned().collect();
    assert_ran_once(fx, &all);
    assert_drained(app, fx, &[qa, qb, qc]).await;
}

/// A job pushed onto another tenant's queue, a job with no tenant stamp, and a job for a tenant
/// that was suspended after dispatch never run. A tenant's own job on the same worker still runs.
pub async fn refusals(app: &Application, fx: &Fixture) {
    let [a, b, c, s] = [
        fx.tenants[0].clone(),
        fx.tenants[1].clone(),
        fx.tenants[2].clone(),
        fx.tenants[3].clone(),
    ];
    let (qa, qb, qc, qs) = (
        fx.queue_of(&a).await,
        fx.queue_of(&b).await,
        fx.queue_of(&c).await,
        fx.queue_of(&s).await,
    );
    let job = |name: &str| Record {
        run: fx.run.clone(),
        job: name.to_owned(),
    };

    assert_eq!(
        dispatch_as(app, fx, &a, job("cross"), Some(qb.clone())).await,
        Ok(true),
        "A's job onto B's queue"
    );
    assert_eq!(
        dispatch_unstamped(app, fx, job("unstamped"), qc.clone()).await,
        Ok(true),
        "an unstamped job onto C's queue"
    );
    assert_eq!(
        dispatch_as(app, fx, &s, job("suspended"), None).await,
        Ok(true)
    );
    REGISTRY.set_status(&s, TenantStatus::Suspended);
    assert_eq!(dispatch_as(app, fx, &a, job("own"), None).await, Ok(true));

    work(
        app,
        fx,
        &[qb.clone(), qc.clone(), qs.clone(), qa.clone()],
        2,
    )
    .await;

    assert_rows(app, fx, &a, &["own".to_owned()]).await;
    assert_rows(app, fx, &b, &[]).await;
    assert_rows(app, fx, &c, &[]).await;
    assert_rows(app, fx, &s, &[]).await;
    let ran: Vec<String> = body_log(&fx.run).into_iter().map(|body| body.job).collect();
    assert_eq!(ran, ["own"], "only A's own job may run");
    assert_drained(app, fx, &[qa, qb, qc, qs]).await;
    // Refused jobs are kept in failed_jobs, one record each, not discarded.
    let failed = failed_payloads(app, fx).await;
    assert_eq!(
        failed.len(),
        3,
        "refused jobs recorded in failed_jobs: {failed:?}"
    );
    for name in ["cross", "unstamped", "suspended"] {
        let quoted = format!("\"{name}\"");
        let found = failed
            .iter()
            .filter(|payload| payload.contains(&quoted))
            .count();
        assert_eq!(found, 1, "{name} was not recorded exactly once");
    }
    REGISTRY.set_status(&s, TenantStatus::Active);
}

/// One tenant's job fails every time. It is tried its three times in its own tenant and then
/// dropped; the other tenants' jobs, the failing tenant's good jobs and the other tenants' flaky
/// jobs all run once, in their own databases.
pub async fn failing(app: &Application, fx: &Fixture) {
    let tenants: Vec<String> = fx.tenants[..4].to_vec();
    let failing = tenants[2].clone();
    let mut expected = Expected::new();
    let mut flaky = Vec::new();
    for tenant in &tenants {
        for k in 0..3 {
            let job = format!("{tenant}-rec-{k}");
            let record = Record {
                run: fx.run.clone(),
                job: job.clone(),
            };
            assert!(
                dispatch_as(app, fx, tenant, record, None)
                    .await
                    .expect("dispatch")
            );
            expect(&mut expected, tenant, job);
        }
        for k in 0..2 {
            let job = format!("{tenant}-flk-{k}");
            let flake = Flaky {
                run: fx.run.clone(),
                job: job.clone(),
                fail_for: failing.clone(),
            };
            assert!(
                dispatch_as(app, fx, tenant, flake, None)
                    .await
                    .expect("dispatch")
            );
            // The failing tenant's job writes its row on each of its three attempts; the others
            // write once.
            let rows = if *tenant == failing { 3 } else { 1 };
            for _ in 0..rows {
                expect(&mut expected, tenant, job.clone());
            }
            flaky.push(job);
        }
    }
    let queues = queues_for(fx, &tenants).await;
    task::join!(work(app, fx, &queues, 2), work(app, fx, &queues, 2));

    let log = body_log(&fx.run);
    for job in &flaky {
        let runs: Vec<_> = log.iter().filter(|body| &body.job == job).collect();
        let owner = job.rsplit_once("-flk-").expect("a flaky job").0;
        if owner == failing {
            assert_eq!(runs.len(), 3, "{job} is tried its three times and no more");
        } else {
            assert_eq!(runs.len(), 1, "{job} succeeds once");
        }
        assert!(
            runs.iter().all(|body| body.tenant == owner),
            "{job} ran in another tenant's context: {runs:?}"
        );
    }
    for tenant in &tenants {
        assert_rows(app, fx, tenant, &expected_of(&expected, tenant)).await;
    }
    assert_drained(app, fx, &queues).await;
}

/// Two tenants may use the same unique key: each tenant's lock is its own, so both jobs run. A
/// second job of the same tenant with that key is still skipped while its lock is held.
pub async fn unique(app: &Application, fx: &Fixture) {
    let [a, b] = [fx.tenants[0].clone(), fx.tenants[1].clone()];
    let key = "monthly-report";
    let make = || Report {
        run: fx.run.clone(),
        key: key.to_owned(),
    };
    assert_eq!(dispatch_as(app, fx, &a, make(), None).await, Ok(true));
    assert_eq!(
        dispatch_as(app, fx, &b, make(), None).await,
        Ok(true),
        "B's key is its own"
    );
    assert_eq!(
        dispatch_as(app, fx, &a, make(), None).await,
        Ok(false),
        "A's second job with the same key is skipped while its lock is held"
    );

    let (id_a, id_b) = (
        unique_id_as(app, &a, key).await,
        unique_id_as(app, &b, key).await,
    );
    assert_ne!(id_a, id_b, "two tenants share a unique id");
    assert!(
        id_a.contains(a.as_str()) && id_b.contains(b.as_str()),
        "{id_a} / {id_b}"
    );

    let queues = vec![fx.queue_of(&a).await, fx.queue_of(&b).await];
    work(app, fx, &queues, 2).await;
    let runs: Vec<String> = body_log(&fx.run)
        .into_iter()
        .filter(|body| body.job == key)
        .map(|body| body.tenant)
        .collect();
    assert_eq!(runs.len(), 2, "both tenants' reports run: {runs:?}");
    assert_rows(app, fx, &a, &[key.to_owned()]).await;
    assert_rows(app, fx, &b, &[key.to_owned()]).await;
    assert_drained(app, fx, &queues).await;
}
