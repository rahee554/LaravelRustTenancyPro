//! Database load inside one request of the tenant: every operation runs on the request's own
//! `tenant:<id>` connection. Half of them save a row; every one reads back which tenant the
//! database belongs to. Saving and reading are timed apart, because on most disks a save costs
//! many times a read.

use std::time::Instant;

use laravel::db;
use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use crate::central_console::budget::{self, Batch, IN_REQUEST};
use crate::central_console::fixtures::{self, LOAD, trim};
use crate::central_console::state::{query, scoped_connection_name};
use crate::central_console::stats::{self, MAX_C, MAX_N, bounded, brief};

/// One operation: its read, and its write when it had one. The bool is whether the database named
/// this tenant.
struct Op {
    write_ms: Option<f64>,
    read_ms: Option<f64>,
    right: Result<bool, String>,
}

/// `POST /probe/stress?n=&c=`: `n` operations (at most 2000), `c` at once (at most 64).
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = match Probe::with_tables(&request).await? {
        Ok(probe) => probe,
        Err(skipped) => return Ok(skipped),
    };
    let n = bounded(query(&request, "n"), 200, MAX_N);
    let c = bounded(query(&request, "c"), 16, MAX_C);
    let tenant = probe.id.as_str();
    let operation = move |i| operation(tenant, i);
    let batch = budget::run(n, c, IN_REQUEST, None, operation).await;
    trim(LOAD).await?;
    let mut row = summary(&batch);
    row["tenant"] = json!(probe.id);
    row["connection"] = json!(scoped_connection_name());
    row["n"] = json!(n);
    row["c"] = json!(c);
    Ok(Json(row))
}

async fn operation(tenant: &str, index: usize) -> Op {
    let mut op = Op {
        write_ms: None,
        read_ms: None,
        right: Ok(true),
    };
    if index.is_multiple_of(2) {
        let began = Instant::now();
        let payload = format!("load-{index}");
        let saved = db::query!(
            "INSERT INTO tenancy_pro_console_load (tenant_id, payload) VALUES ({tenant}, {payload})"
        )
        .statement()
        .await;
        match saved {
            Ok(_) => op.write_ms = Some(began.elapsed().as_secs_f64() * 1000.0),
            Err(error) => {
                op.right = Err(brief(error));
                return op;
            }
        }
    }
    let began = Instant::now();
    match fixtures::owner().await {
        Ok(owner) => {
            op.read_ms = Some(began.elapsed().as_secs_f64() * 1000.0);
            op.right = Ok(owner.as_deref() == Some(tenant));
        }
        Err(error) => op.right = Err(brief(error)),
    }
    op
}

fn summary(batch: &Batch<Op>) -> Value {
    let results = &batch.results;
    let reads: Vec<f64> = results.iter().filter_map(|op| op.read_ms).collect();
    let writes: Vec<f64> = results.iter().filter_map(|op| op.write_ms).collect();
    let all: Vec<f64> = results
        .iter()
        .map(|op| op.read_ms.unwrap_or(0.0) + op.write_ms.unwrap_or(0.0))
        .collect();
    let errors: Vec<&String> = results
        .iter()
        .filter_map(|op| op.right.as_ref().err())
        .collect();
    let wrong = results.iter().filter(|op| op.right == Ok(false)).count();
    let mut row = json!({
        "ok": batch.done() - errors.len() - wrong,
        "errors": errors.len(),
        "mismatches": wrong,
        "passed": budget::passed(batch.done(), errors.len(), wrong),
        "first_error": errors.first(),
        "ops_per_sec": stats::ops_per_sec(batch.done(), batch.total_ms),
        "latency_ms": stats::latency(&all),
        "histogram": stats::histogram(&all),
        "reads": stats::kind(&reads, batch.total_ms),
        "writes": stats::kind(&writes, batch.total_ms),
    });
    batch.describe(&mut row, Some(writes.len()));
    row
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn batch(requested: usize, results: Vec<Op>) -> Batch<Op> {
        Batch {
            requested,
            results,
            total_ms: 20_000.0,
            limit: Duration::from_secs(20),
        }
    }

    fn op(write: bool, right: Result<bool, String>) -> Op {
        Op {
            write_ms: write.then_some(700.0),
            read_ms: Some(1.0),
            right,
        }
    }

    #[test]
    fn a_load_that_stopped_early_passes_with_a_note_and_counts_only_what_ran() {
        let row = summary(&batch(
            500,
            (0..164).map(|i| op(i % 2 == 0, Ok(true))).collect(),
        ));
        assert_eq!(
            (&row["passed"], &row["stopped_early"]),
            (&json!(true), &json!(true))
        );
        assert_eq!((&row["done"], &row["ok"]), (&json!(164), &json!(164)));
        assert_eq!(row["errors"], 0);
        assert_eq!(
            (&row["writes"]["count"], &row["reads"]["count"]),
            (&json!(82), &json!(164))
        );
        let note = row["note"].as_str().expect("a note");
        assert!(
            note.starts_with("stopped at 20 s after 164 of 500"),
            "{note}"
        );
        assert!(note.contains("4.1 writes per second"), "{note}");
    }

    #[test]
    fn a_wrong_tenant_before_the_stop_still_fails() {
        let row = summary(&batch(500, vec![op(true, Ok(true)), op(false, Ok(false))]));
        assert_eq!(
            (&row["passed"], &row["mismatches"]),
            (&json!(false), &json!(1))
        );
        let row = summary(&batch(500, vec![op(true, Err("gone".to_owned()))]));
        assert_eq!((&row["passed"], &row["errors"]), (&json!(false), &json!(1)));
    }

    #[test]
    fn nothing_finished_is_a_failure_without_an_invented_latency() {
        let row = summary(&batch(500, Vec::new()));
        assert_eq!(row["passed"], false);
        assert_eq!(row["latency_ms"], Value::Null);
        assert_eq!(row["writes"]["latency_ms"], Value::Null);
    }
}
