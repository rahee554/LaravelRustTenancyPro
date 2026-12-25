//! Audit first: the `started` row is written before an action runs, so an action that cannot be
//! recorded is not performed. A second row says how it went.

use laravel::db::Connection;

use super::audit_log;
use super::front::Arrival;
use super::store::audit::Outcome;

/// What is about to be done.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Act<'a> {
    /// The operator.
    pub(crate) actor: &'a str,
    /// At most 40 characters, such as `tenant.suspend`.
    pub(crate) action: &'static str,
    pub(crate) target: &'a str,
    /// What the operator typed, such as a reason. Never a secret.
    pub(crate) detail: &'a str,
}

/// Records `act`, then runs `work`. `work` is not polled when the first row cannot be written.
/// Its `Err` is a sentence for the operator and is recorded with the `failed` row.
pub(crate) async fn run<T>(
    conn: &Connection,
    arrival: &Arrival,
    act: Act<'_>,
    work: impl Future<Output = Result<T, String>>,
) -> laravel::Result<Result<T, String>> {
    record(conn, arrival, &act, Outcome::Started, act.detail).await?;
    let result = work.await;
    let written = match &result {
        Ok(_) => record(conn, arrival, &act, Outcome::Done, act.detail).await,
        Err(why) => record(conn, arrival, &act, Outcome::Failed, why).await,
    };
    // The action has happened: a lost second row must not report it as not done.
    if let Err(error) = written {
        audit_log::log_failure("audit", &error);
    }
    Ok(result)
}

async fn record(
    conn: &Connection,
    arrival: &Arrival,
    act: &Act<'_>,
    outcome: Outcome,
    detail: &str,
) -> laravel::Result<()> {
    audit_log::request(
        conn, arrival, act.actor, act.action, act.target, outcome, detail,
    )
    .await
}
