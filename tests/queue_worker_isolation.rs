//! Tenant queues under load, through the framework's real workers (`queue:work`).
//!
//! Several tenants dispatch many jobs onto their own queues, several workers run at once, and each
//! job writes to its default connection, which `TenantJob` has pointed at the job's tenant. The
//! phases check that every job ran once, in its own tenant's database, and that the queues, the
//! refusals and the failures stay separated.
//!
//! The default part runs whenever `laravel` and `sqlite` are on, with SQLite tenant files and the central database
//! queue, and needs no server:
//!
//! ```text
//! cargo test --features laravel,sqlite --test queue_worker_isolation
//! ```
//!
//! Print the measured numbers with `-- --nocapture`. The Redis and MySQL parts are ignored by
//! default and run live (see docs/TESTING.md).
#![cfg(all(feature = "laravel", feature = "sqlite"))]

#[path = "queue_worker_isolation/checks.rs"]
mod checks;
#[path = "queue_worker_isolation/jobs.rs"]
mod jobs;
#[cfg(feature = "mysql")]
#[path = "queue_worker_isolation/mysql.rs"]
mod mysql;
#[path = "queue_worker_isolation/phases.rs"]
mod phases;
#[cfg(feature = "redis")]
#[path = "queue_worker_isolation/redis_backend.rs"]
mod redis_backend;
#[path = "queue_worker_isolation/sqlite.rs"]
mod sqlite;
#[path = "queue_worker_isolation/support.rs"]
mod support;

use laravel::Application;

use support::Fixture;
#[cfg(any(feature = "mysql", feature = "redis"))]
use support::Kind;

/// Builds the fixture, prepares its storage, runs one phase, then finishes: the application is
/// dropped and the scratch directory or databases are removed. The prepare and the phase run in
/// their own task, so a panic in either still reaches the cleanup, and the panic is then resumed.
macro_rules! isolation_test {
    ($app:ident, $fixture:expr, $backend:ident, $phase:path) => {{
        let fx: Fixture = $fixture;
        let app = std::sync::Arc::new($app);
        let (task_app, task_fx) = (app.clone(), fx.clone());
        let outcome = laravel::task::spawn(async move {
            $backend::prepare(&task_app, &task_fx).await;
            $phase(&task_app, &task_fx).await;
        })
        .await;
        let app = std::sync::Arc::try_unwrap(app)
            .unwrap_or_else(|_| panic!("the test kept its application after its task ended"));
        $backend::finish(app, &fx).await;
        if let Err(error) = outcome {
            if error.is_panic() {
                std::panic::resume_unwind(error.into_panic());
            }
            panic!("the test task was cancelled");
        }
    }};
}

fn sqlite_load() -> Application {
    sqlite::app("load", 8, None)
}

fn sqlite_separation() -> Application {
    sqlite::app("sep", 3, None)
}

fn sqlite_refusals() -> Application {
    sqlite::app("refuse", 4, None)
}

fn sqlite_failing() -> Application {
    sqlite::app("fail", 4, None)
}

fn sqlite_unique() -> Application {
    sqlite::app("unique", 2, None)
}

#[laravel::test(app = sqlite_load)]
async fn sqlite_load_runs_every_job_once_in_its_own_tenant_file(app: Application) {
    isolation_test!(
        app,
        Fixture::new("load", 8, support::Kind::Database),
        sqlite,
        phases::load
    );
}

#[laravel::test(app = sqlite_separation)]
async fn sqlite_a_worker_on_one_queue_leaves_the_other_tenants_jobs_waiting(app: Application) {
    isolation_test!(
        app,
        Fixture::new("sep", 3, support::Kind::Database),
        sqlite,
        phases::separation
    );
}

#[laravel::test(app = sqlite_refusals)]
async fn sqlite_wrong_queue_unstamped_and_suspended_jobs_never_run(app: Application) {
    isolation_test!(
        app,
        Fixture::new("refuse", 4, support::Kind::Database),
        sqlite,
        phases::refusals
    );
}

#[laravel::test(app = sqlite_failing)]
async fn sqlite_a_failing_tenant_retries_in_its_own_tenant_only(app: Application) {
    isolation_test!(
        app,
        Fixture::new("fail", 4, support::Kind::Database),
        sqlite,
        phases::failing
    );
}

#[laravel::test(app = sqlite_unique)]
async fn sqlite_unique_ids_of_two_tenants_do_not_collide(app: Application) {
    isolation_test!(
        app,
        Fixture::new("unique", 2, support::Kind::Database),
        sqlite,
        phases::unique
    );
}

// The Redis part: the same five phases, with the jobs in Redis. Needs `--features redis,sqlite`.

#[cfg(feature = "redis")]
fn redis_load() -> Application {
    redis_backend::app("rload", 8)
}

#[cfg(feature = "redis")]
fn redis_separation() -> Application {
    redis_backend::app("rsep", 3)
}

#[cfg(feature = "redis")]
fn redis_refusals() -> Application {
    redis_backend::app("rrefuse", 4)
}

#[cfg(feature = "redis")]
fn redis_failing() -> Application {
    redis_backend::app("rfail", 4)
}

#[cfg(feature = "redis")]
fn redis_unique() -> Application {
    redis_backend::app("runique", 2)
}

#[cfg(feature = "redis")]
#[laravel::test(app = redis_load)]
#[ignore = "needs a live Redis server: set TENANCY_PRO_TEST_REDIS_URL, then run with --ignored"]
async fn redis_load_runs_every_job_once_in_its_own_tenant_file(app: Application) {
    isolation_test!(
        app,
        Fixture::new("rload", 8, Kind::Redis),
        redis_backend,
        phases::load
    );
}

#[cfg(feature = "redis")]
#[laravel::test(app = redis_separation)]
#[ignore = "needs a live Redis server: set TENANCY_PRO_TEST_REDIS_URL, then run with --ignored"]
async fn redis_a_worker_on_one_queue_leaves_the_other_tenants_jobs_waiting(app: Application) {
    isolation_test!(
        app,
        Fixture::new("rsep", 3, Kind::Redis),
        redis_backend,
        phases::separation
    );
}

#[cfg(feature = "redis")]
#[laravel::test(app = redis_refusals)]
#[ignore = "needs a live Redis server: set TENANCY_PRO_TEST_REDIS_URL, then run with --ignored"]
async fn redis_wrong_queue_unstamped_and_suspended_jobs_never_run(app: Application) {
    isolation_test!(
        app,
        Fixture::new("rrefuse", 4, Kind::Redis),
        redis_backend,
        phases::refusals
    );
}

#[cfg(feature = "redis")]
#[laravel::test(app = redis_failing)]
#[ignore = "needs a live Redis server: set TENANCY_PRO_TEST_REDIS_URL, then run with --ignored"]
async fn redis_a_failing_tenant_retries_in_its_own_tenant_only(app: Application) {
    isolation_test!(
        app,
        Fixture::new("rfail", 4, Kind::Redis),
        redis_backend,
        phases::failing
    );
}

#[cfg(feature = "redis")]
#[laravel::test(app = redis_unique)]
#[ignore = "needs a live Redis server: set TENANCY_PRO_TEST_REDIS_URL, then run with --ignored"]
async fn redis_unique_ids_of_two_tenants_do_not_collide(app: Application) {
    isolation_test!(
        app,
        Fixture::new("runique", 2, Kind::Redis),
        redis_backend,
        phases::unique
    );
}

// The MySQL part: the same five phases, with tenant databases and the central database on the
// live server. Needs `--features mysql,sqlite` and TENANCY_PRO_TEST_MYSQL_URL.

#[cfg(feature = "mysql")]
fn mysql_load() -> Application {
    mysql::app("mload", 8)
}

#[cfg(feature = "mysql")]
fn mysql_separation() -> Application {
    mysql::app("msep", 3)
}

#[cfg(feature = "mysql")]
fn mysql_refusals() -> Application {
    mysql::app("mrefuse", 4)
}

#[cfg(feature = "mysql")]
fn mysql_failing() -> Application {
    mysql::app("mfail", 4)
}

#[cfg(feature = "mysql")]
fn mysql_unique() -> Application {
    mysql::app("munique", 2)
}

#[cfg(feature = "mysql")]
#[laravel::test(app = mysql_load)]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL, then run with --ignored"]
async fn mysql_load_runs_every_job_once_in_its_own_tenant_database(app: Application) {
    isolation_test!(
        app,
        Fixture::new("mload", 8, Kind::Database),
        mysql,
        phases::load
    );
}

#[cfg(feature = "mysql")]
#[laravel::test(app = mysql_separation)]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL, then run with --ignored"]
async fn mysql_a_worker_on_one_queue_leaves_the_other_tenants_jobs_waiting(app: Application) {
    isolation_test!(
        app,
        Fixture::new("msep", 3, Kind::Database),
        mysql,
        phases::separation
    );
}

#[cfg(feature = "mysql")]
#[laravel::test(app = mysql_refusals)]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL, then run with --ignored"]
async fn mysql_wrong_queue_unstamped_and_suspended_jobs_never_run(app: Application) {
    isolation_test!(
        app,
        Fixture::new("mrefuse", 4, Kind::Database),
        mysql,
        phases::refusals
    );
}

#[cfg(feature = "mysql")]
#[laravel::test(app = mysql_failing)]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL, then run with --ignored"]
async fn mysql_a_failing_tenant_retries_in_its_own_tenant_only(app: Application) {
    isolation_test!(
        app,
        Fixture::new("mfail", 4, Kind::Database),
        mysql,
        phases::failing
    );
}

#[cfg(feature = "mysql")]
#[laravel::test(app = mysql_unique)]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL, then run with --ignored"]
async fn mysql_unique_ids_of_two_tenants_do_not_collide(app: Application) {
    isolation_test!(
        app,
        Fixture::new("munique", 2, Kind::Database),
        mysql,
        phases::unique
    );
}
