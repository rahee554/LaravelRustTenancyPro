//! What a try to measure changes in the stored state.

use laravel::db::Connection;

use super::Outcome;
use super::change::{self, Point};
use crate::admin_console::store::sizes::{self as store, Latest, SHARED};

/// The new state: a failed try keeps the last size; a shared tenant has none.
pub(crate) fn next(
    old: Option<Latest>,
    id: &str,
    outcome: &Outcome,
    week: Option<Point>,
    month: Option<Point>,
    now: i64,
) -> Latest {
    let old = old.filter(|old| !old.is_shared());
    let empty = Latest {
        tenant_id: id.to_owned(),
        tried_at: now,
        ..Latest::default()
    };
    match outcome {
        Outcome::Measured(detail, engine) => Latest {
            engine: engine.map(str::to_owned),
            taken_at: Some(now),
            total: Some(change::stored(detail.bytes)),
            data: detail.data_bytes.map(change::stored),
            index: detail.index_bytes.map(change::stored),
            tables: Some(change::stored(detail.tables)),
            rows: detail.rows.map(change::stored),
            previous: old.and_then(|old| old.point()),
            week,
            month,
            ..empty
        },
        Outcome::Shared => Latest {
            engine: Some(SHARED.to_owned()),
            ..empty
        },
        Outcome::Failed(why) => Latest {
            tried_at: now,
            problem: Some((*why).to_owned()),
            ..old.unwrap_or(empty)
        },
    }
}

/// Stores one result.
pub(crate) async fn record(
    conn: &Connection,
    id: &str,
    outcome: &Outcome,
    now: i64,
) -> laravel::Result<()> {
    let old = store::find(conn, id).await?;
    let today = change::day(now);
    let week = store::at_or_before(conn, id, today - 7).await?;
    let month = store::at_or_before(conn, id, today - 30).await?;
    let row = next(old, id, outcome, week, month, now);
    if *outcome == Outcome::Shared {
        // Sizes from before the tenant moved are not its sizes now.
        store::forget(conn, id).await?;
    }
    let day = matches!(outcome, Outcome::Measured(..)).then_some(today);
    store::save(conn, &row, day).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::usage::Detail;

    fn measured(bytes: u64) -> Outcome {
        let detail = Detail {
            bytes,
            ..Detail::default()
        };
        Outcome::Measured(detail, Some("sqlite"))
    }

    #[test]
    fn a_failed_try_keeps_the_last_size() {
        let first = next(None, "a", &measured(100), None, None, 10);
        let failed = next(
            Some(first),
            "a",
            &Outcome::Failed("no answer"),
            None,
            None,
            20,
        );
        assert_eq!((failed.total, failed.taken_at), (Some(100), Some(10)));
        assert_eq!(failed.tried_at, 20);
        assert_eq!(failed.problem.as_deref(), Some("no answer"));
        let never = next(None, "a", &Outcome::Failed("no answer"), None, None, 20);
        assert_eq!((never.total, never.previous), (None, None));
    }

    #[test]
    fn a_new_size_clears_the_problem_and_remembers_the_one_before() {
        let first = next(None, "a", &measured(100), None, None, 10);
        let failed = next(Some(first), "a", &Outcome::Failed("x"), None, None, 20);
        let smaller = next(Some(failed), "a", &measured(0), None, None, 30);
        assert_eq!((smaller.total, smaller.problem.clone()), (Some(0), None));
        assert_eq!(smaller.previous, Some(Point { bytes: 100, at: 10 }));
        let huge = next(None, "a", &measured(u64::MAX), None, None, 1);
        assert_eq!(huge.total, Some(i64::MAX));
    }

    #[test]
    fn a_shared_tenant_has_no_size_of_its_own() {
        let first = next(None, "a", &measured(100), None, None, 10);
        let shared = next(Some(first), "a", &Outcome::Shared, None, None, 20);
        assert!(shared.is_shared());
        assert_eq!((shared.total, shared.previous), (None, None));
    }
}
