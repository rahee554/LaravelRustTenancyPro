use super::*;

fn batch(ends: Vec<End>) -> Batch<Op> {
    Batch {
        requested: MOST,
        results: ends.into_iter().map(|end| Op { ms: 2.0, end }).collect(),
        total_ms: 1000.0,
        limit: Duration::from_secs(1),
    }
}

const ADDED: End = End::Done {
    added: 1,
    raised: false,
};
const RAISED: End = End::Done {
    added: 0,
    raised: true,
};

#[test]
fn a_lost_row_or_a_lost_change_is_found() {
    let work = batch(vec![
        ADDED,
        ADDED,
        End::Done {
            added: -1,
            raised: false,
        },
    ]);
    assert_eq!(
        summary(Work::Mixed, &work, (10, 5), (11, 5))["rows"]["right"],
        true
    );
    assert_eq!(
        summary(Work::Mixed, &work, (10, 5), (10, 5))["rows"]["right"],
        false
    );
    let work = batch(vec![RAISED, RAISED]);
    assert_eq!(
        summary(Work::OneRow, &work, (10, 5), (10, 7))["counter"]["right"],
        true
    );
    assert_eq!(
        summary(Work::OneRow, &work, (10, 5), (10, 6))["counter"]["right"],
        false
    );
}

#[test]
fn giving_up_is_counted_apart_from_errors_and_has_no_time() {
    let row = summary(
        Work::Insert,
        &batch(vec![ADDED, End::GaveUp, End::Failed("no".to_owned())]),
        (0, 0),
        (1, 0),
    );
    assert_eq!(
        (&row["count"], &row["gave_up"], &row["errors"]),
        (&json!(1), &json!(1), &json!(1))
    );
    assert_eq!(row["samples_ms"].as_array().map(Vec::len), Some(1));
}

#[test]
fn a_lost_lock_is_told_from_a_real_error() {
    for text in [
        "error returned from database: (code: 5) database is locked",
        "1205 (HY000): Lock wait timeout exceeded; try restarting transaction",
        "Deadlock found when trying to get lock",
        "deadlock detected",
        "pool timed out while waiting for an open connection",
    ] {
        assert!(gave_up(text), "{text}");
    }
    assert!(!gave_up("no such table: rows"));
}

#[test]
fn a_mix_has_about_the_named_shares_and_never_the_one_row() {
    let mut counts = std::collections::BTreeMap::new();
    for at in 0..10_000 {
        *counts.entry(Work::Mixed.step(at).name()).or_insert(0) += 1;
    }
    for (name, share) in [
        ("read", 4500),
        ("list", 2500),
        ("insert", 1000),
        ("update", 1500),
        ("delete", 500),
    ] {
        assert!(
            (i32::abs(counts[name] - share)) < 250,
            "{name}: {}",
            counts[name]
        );
    }
    assert!(!counts.contains_key("one-row") && !counts.contains_key("mixed"));
    assert_eq!(Work::parse("one-row"), Some(Work::OneRow));
    assert_eq!(Work::parse("drop"), None);
}
