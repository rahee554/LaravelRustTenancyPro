//! A time budget for a batch of operations.
//!
//! The framework ends a request after 30 seconds. On a slow disk one commit can take most of a
//! second, so a batch of a few hundred writes would be cut off with nothing to show. A batch run
//! through [`run`] stops starting operations when its budget is used up, lets the ones in flight
//! finish, and reports how many really ran. Stopping early is not a failure: only errors and
//! wrong-tenant answers are, and a batch in which nothing finished.

use std::convert::Infallible;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use laravel::task;
use serde_json::{Value, json};

/// The budget of a batch that runs inside one request.
pub(super) const IN_REQUEST: Duration = Duration::from_secs(20);

/// What a batch did.
pub(super) struct Batch<T> {
    /// Operations asked for.
    pub requested: usize,
    /// The result of each operation that ran, in order.
    pub results: Vec<T>,
    /// Wall time of the batch.
    pub total_ms: f64,
    /// The budget it had.
    pub limit: Duration,
}

impl<T> Batch<T> {
    /// Operations that ran.
    pub(super) fn done(&self) -> usize {
        self.results.len()
    }

    /// Whether some operations never started.
    pub(super) fn stopped_early(&self) -> bool {
        self.done() < self.requested
    }

    /// Adds `requested`, `done`, `stopped_early`, `total_ms` and, when it stopped early, `note`.
    /// `writes` is the number of saved rows, for a note that names the slow part.
    pub(super) fn describe(&self, row: &mut Value, writes: Option<usize>) {
        row["requested"] = json!(self.requested);
        row["done"] = json!(self.done());
        row["stopped_early"] = json!(self.stopped_early());
        row["total_ms"] = json!(super::stats::round(self.total_ms));
        if self.stopped_early() {
            row["note"] = json!(note(
                self.limit,
                self.done(),
                self.requested,
                writes,
                self.total_ms
            ));
        }
    }
}

/// What the page shows beside a batch that stopped early.
fn note(
    limit: Duration,
    done: usize,
    requested: usize,
    writes: Option<usize>,
    total_ms: f64,
) -> String {
    let stopped = format!(
        "stopped at {} s after {done} of {requested}",
        limit.as_secs()
    );
    match writes {
        Some(writes) if writes > 0 => format!(
            "{stopped}; this server saves about {} writes per second",
            super::stats::ops_per_sec(writes, total_ms)
        ),
        _ => stopped,
    }
}

/// Whether a batch passed: something finished, nothing failed and nothing came from another
/// tenant. Operations that never ran count as neither.
pub(super) fn passed(done: usize, errors: usize, wrong_tenant: usize) -> bool {
    done > 0 && errors == 0 && wrong_tenant == 0
}

/// Runs `operation` for `0..n`, `c` at a time, until `limit` is used up or `cancel` is set.
pub(super) async fn run<T, F, Fut>(
    n: usize,
    c: usize,
    limit: Duration,
    cancel: Option<&AtomicBool>,
    operation: F,
) -> Batch<T>
where
    F: Fn(usize) -> Fut,
    Fut: Future<Output = T>,
{
    let started = Instant::now();
    let operation = &operation;
    let results: Vec<Option<T>> = task::map(0..n, c.max(1), move |i| async move {
        let cancelled = cancel.is_some_and(|flag| flag.load(Ordering::Relaxed));
        if cancelled || started.elapsed() >= limit {
            return Ok::<_, Infallible>(None);
        }
        Ok(Some(operation(i).await))
    })
    .await
    .unwrap_or_else(|never| match never {});
    Batch {
        requested: n,
        results: results.into_iter().flatten().collect(),
        total_ms: started.elapsed().as_secs_f64() * 1000.0,
        limit,
    }
}

#[cfg(test)]
mod tests {
    use laravel::time::ToSpan;

    use super::*;

    #[laravel::test]
    async fn a_slow_batch_stops_starting_work_and_reports_what_ran() {
        let batch = run(100, 2, Duration::from_millis(60), None, |i| async move {
            task::sleep(25.milliseconds()).await;
            i
        })
        .await;
        assert!(batch.stopped_early());
        assert!(batch.done() >= 2 && batch.done() < 100, "{}", batch.done());
        assert!(
            passed(batch.done(), 0, 0),
            "stopping early is not a failure"
        );
        let mut row = json!({});
        batch.describe(&mut row, None);
        assert_eq!(row["requested"], 100);
        assert_eq!(row["done"], batch.done());
        assert_eq!(row["stopped_early"], true);
        let note = row["note"].as_str().expect("a note");
        assert!(
            note.contains(&format!("after {} of 100", batch.done())),
            "{note}"
        );
    }

    #[laravel::test]
    async fn a_batch_that_finishes_has_no_note() {
        let batch = run(5, 2, IN_REQUEST, None, |i| async move { i }).await;
        assert_eq!(batch.results, [0, 1, 2, 3, 4]);
        let mut row = json!({});
        batch.describe(&mut row, Some(3));
        assert_eq!(row["stopped_early"], false);
        assert!(row.get("note").is_none());
    }

    #[laravel::test]
    async fn no_finished_operation_is_a_failure() {
        let batch = run(5, 1, Duration::ZERO, None, |i| async move { i }).await;
        assert_eq!(batch.done(), 0);
        assert!(!passed(batch.done(), 0, 0));
    }

    #[test]
    fn a_wrong_tenant_or_an_error_before_the_stop_still_fails() {
        assert!(!passed(40, 0, 1));
        assert!(!passed(40, 1, 0));
        assert!(passed(40, 0, 0));
    }

    #[test]
    fn the_note_names_the_write_rate_only_when_rows_were_saved() {
        let text = note(IN_REQUEST, 164, 500, Some(27), 20_000.0);
        assert_eq!(
            text,
            "stopped at 20 s after 164 of 500; this server saves about 1.35 writes per second"
        );
        assert_eq!(
            note(IN_REQUEST, 3, 9, Some(0), 1.0),
            "stopped at 20 s after 3 of 9"
        );
    }

    #[laravel::test]
    async fn a_cancelled_batch_starts_nothing_more() {
        let cancel = AtomicBool::new(true);
        let batch = run(5, 1, IN_REQUEST, Some(&cancel), |i| async move { i }).await;
        assert_eq!(batch.done(), 0);
    }
}
