//! One kind of work for a while, and whether the table adds up afterwards.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::step::{Rows, counter, one, random};
use super::table::count;
use crate::central_console::budget::{self, Batch};
use crate::central_console::stats::{ops_per_sec, round};

/// Operations of one request at most, so its answer stays small.
const MOST: usize = 20_000;

/// What to do with the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::central_console) enum Work {
    Read,
    List,
    Insert,
    Update,
    OneRow,
    Mixed,
    Delete,
}

impl Work {
    /// In the order a run does them: deleting comes last, because it empties the table.
    pub(in crate::central_console) const ALL: [Self; 7] = [
        Self::Read,
        Self::List,
        Self::Insert,
        Self::Update,
        Self::OneRow,
        Self::Mixed,
        Self::Delete,
    ];

    pub(in crate::central_console) fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::List => "list",
            Self::Insert => "insert",
            Self::Update => "update",
            Self::OneRow => "one-row",
            Self::Mixed => "mixed",
            Self::Delete => "delete",
        }
    }

    pub(in crate::central_console) fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|work| work.name() == name)
    }

    /// The operation number `at` of this work: in a mix 45 reads, 25 lists, 10 inserts, 15 updates
    /// and 5 deletes of a hundred.
    fn step(self, at: usize) -> Self {
        if self != Self::Mixed {
            return self;
        }
        match random(at, 7) % 100 {
            0..45 => Self::Read,
            45..70 => Self::List,
            70..80 => Self::Insert,
            80..95 => Self::Update,
            _ => Self::Delete,
        }
    }
}

/// How one operation ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum End {
    /// Done; how many rows it added or removed, and whether it raised the one row's counter.
    Done {
        added: i64,
        raised: bool,
    },
    /// The database made it wait too long for another one, and gave up. Nothing was changed.
    GaveUp,
    /// It read a row of another tenant.
    Wrong,
    /// No row is left to delete.
    NoneLeft,
    Failed(String),
}

struct Op {
    ms: f64,
    end: End,
}

/// Whether an error says that the operation lost against others and was undone: SQLite's busy
/// answer, a lock wait or deadlock of the servers, or no free connection.
fn gave_up(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    [
        "database is locked",
        "database table is locked",
        "lock wait timeout",
        "deadlock",
        "lock timeout",
        "could not serialize",
        "timed out while waiting for an open connection",
    ]
    .iter()
    .any(|known| error.contains(known))
}

pub(super) async fn run(
    tenant: &str,
    work: Work,
    c: usize,
    seconds: u64,
) -> laravel::Result<Value> {
    let before = count().await?;
    let rows = Rows::read(before).await?;
    let total = counter(rows.first).await?;
    let all = &rows;
    let batch = budget::run(
        MOST,
        c,
        Duration::from_secs(seconds),
        None,
        move |at| async move {
            let began = Instant::now();
            let end = match one(tenant, work.step(at), all, at).await {
                Ok(end) => end,
                Err(error) => {
                    let text = error.to_string();
                    if gave_up(&text) {
                        End::GaveUp
                    } else {
                        End::Failed(text.chars().take(160).collect())
                    }
                }
            };
            Op {
                ms: began.elapsed().as_secs_f64() * 1000.0,
                end,
            }
        },
    )
    .await;
    let after = (count().await?, counter(rows.first).await?);
    Ok(summary(work, &batch, (before, total), after))
}

/// The numbers of one kind of work. `before` and `after` are the rows and the one row's counter.
fn summary(work: Work, batch: &Batch<Op>, before: (i64, i64), after: (i64, i64)) -> Value {
    let ends = |wanted: &End| batch.results.iter().filter(|op| op.end == *wanted).count();
    let done = |op: &&Op| matches!(op.end, End::Done { .. });
    let samples: Vec<f64> = batch
        .results
        .iter()
        .filter(done)
        .map(|op| round(op.ms))
        .collect();
    let (mut added, mut raised) = (0, 0);
    let mut failed = Vec::new();
    for op in &batch.results {
        match &op.end {
            End::Done {
                added: rows,
                raised: up,
            } => {
                added += rows;
                raised += i64::from(*up);
            }
            End::Failed(text) => failed.push(text),
            _ => {}
        }
    }
    let rows_right = after.0 == before.0 + added;
    // In a mix nobody raises the one row, so its counter must then be as it was.
    let counter_right = work == Work::Update || after.1 == before.1 + raised;
    json!({
        "op": work.name(),
        "count": samples.len(),
        "ops_per_sec": ops_per_sec(samples.len(), batch.total_ms),
        "total_ms": round(batch.total_ms),
        "samples_ms": samples,
        "gave_up": ends(&End::GaveUp),
        "wrong_tenant": ends(&End::Wrong),
        "none_left": ends(&End::NoneLeft) > 0,
        "capped": !batch.stopped_early(),
        "errors": failed.len(),
        "first_error": failed.first(),
        "rows": { "right": rows_right, "before": before.0, "changed": added, "after": after.0 },
        "counter": { "right": counter_right, "before": before.1, "raised": raised, "after": after.1 },
    })
}

#[cfg(test)]
mod tests;
