//! The job of the Workers test. It writes down which tenant it ran for and which database was open,
//! in a file of its own that the console reads afterwards. The folder is named by an environment
//! variable that only the worker process started by the test has, so the same job picked up by
//! any other worker does nothing.

use std::path::PathBuf;

use laravel::context::get_hidden;
use laravel::db;
use laravel::queue::{Attempt, IntoMiddleware, Queueable, job};
use serde_json::{Value, json};

use super::directory::ConsoleEngine;
use super::state::scoped_connection_name;
use crate::queue::{TENANT_MARKER, TenantJob};

/// Names the folder the test's worker writes results to.
pub(super) const RESULT_DIR: &str = "TENANCY_PRO_CONSOLE_WORKER_DIR";

/// One job of the test. `job` is its number.
#[derive(Queueable)]
pub(super) struct ConsoleJob {
    pub(super) job: u32,
}

#[job(name = "tenancy_pro.console.probe.v1", tries = 5, backoff = 0.seconds())]
impl ConsoleJob {
    fn middleware(&self) -> impl IntoMiddleware {
        TenantJob
    }

    async fn handle(self, attempt: &Attempt) -> laravel::Result<()> {
        let tenant = get_hidden::<String>(TENANT_MARKER).unwrap_or_default();
        let conn = db::default_connection()?;
        let open = super::probes::open_database_name(&conn).await?;
        record(
            self.job,
            &json!({
                "job": self.job, "ran": true, "tenant": tenant, "queue": attempt.queue(),
                "connection": scoped_connection_name(), "database": open,
                "engine": ConsoleEngine::of(conn.driver()),
            }),
        )
    }

    async fn failed(self, error: &laravel::Error, attempt: &Attempt) -> laravel::Result<()> {
        let reason: String = error.to_string().chars().take(200).collect();
        record(
            self.job,
            &json!({ "job": self.job, "ran": false, "queue": attempt.queue(), "reason": reason }),
        )
    }
}

/// Appends one line to the job's own file: a job that ran twice has two lines.
fn record(job: u32, result: &Value) -> laravel::Result<()> {
    use std::io::Write as _;
    let Some(dir) = std::env::var_os(RESULT_DIR).map(PathBuf::from) else {
        return Ok(());
    };
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(format!("{job}.jsonl")))?;
    writeln!(file, "{result}")?;
    Ok(())
}
