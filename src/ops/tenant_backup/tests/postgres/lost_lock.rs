//! The lock is lost, and the tenant writes `W`, at every single moment of a run: in a process that was
//! frozen, for example. Without the lock nothing is changed any more, so nothing is lost, and the
//! operator is not told otherwise. The rows have the names of `proofs/models/restore_fixed.py`.

use std::collections::BTreeSet;

use super::fakes::{OTHER_RUN, Rows};
use super::*;

/// `here` in the tenant's schema and `aside` in the kept one, which a cut-off restore left.
fn server(here: &[&'static str], aside: &[&'static str], loses_at: usize) -> Server {
    let cut_off = !aside.is_empty();
    let mark = if cut_off { OTHER_RUN } else { "" };
    Server {
        holds: Mutex::new(PgState {
            interrupted: cut_off,
            mark: mark.to_owned(),
            ..tables(3 * here.len() as i64)
        }),
        aside: Mutex::new(tables(3 * aside.len() as i64)),
        loads: tables(2),
        rows: Mutex::new(Rows {
            here: here.iter().copied().collect(),
            aside: aside.iter().copied().collect(),
            dumped: BTreeSet::new(),
        }),
        loses_at,
        ..Server::default()
    }
}

/// Whether the operator reads that the earlier data is in a file.
fn text_offers_a_file(text: &str) -> bool {
    text.contains("also in") || text.contains("earlier data is in the pre-restore")
}

/// What must be true after a run that lost its lock and ended with `err`.
fn nothing_is_lost(case: &Case, before: &[&'static str], err: &BackupError, at: &str) {
    let rows = case.server.rows.lock().unwrap();
    let saved = case.files().contains(&"a-9.dump".to_owned());
    for row in before {
        let found = rows.here.contains(row)
            || rows.aside.contains(row)
            || (saved && rows.dumped.contains(row));
        assert!(found, "{at}: {row} is lost: {err}");
    }
    let offered = err.pre_restore_backup().is_some() || text_offers_a_file(&err.to_string());
    if offered {
        assert!(rows.dumped.contains("D"), "{at}: another file: {err}");
    }
    let written = rows.here.contains("W") || rows.aside.contains("W");
    assert!(written, "{at}: what the tenant wrote is lost: {err}");
    let text = err.to_string();
    if matches!(err, BackupError::NotRestored { .. }) || text.contains("unchanged") {
        let in_place = rows.here.contains("D") && rows.aside.is_empty();
        assert!(in_place, "{at}: the earlier data is not in place: {err}");
    }
    if !rows.aside.is_empty() && !case.steps().is_empty() {
        assert!(matches!(err, BackupError::KeptAside { .. }), "{at}: {err}");
        assert!(text.contains("tenancy_pro_before_restore"), "{at}: {err}");
        assert!(text.contains("--put-back"), "{at}: {err}");
    }
}

/// Runs it again and again, each time with the loss one moment later, until a run ends before it.
/// `least`: how many moments there are, so that the test cannot pass without them.
fn at_every_moment(
    name: &str,
    (here, aside): (&[&'static str], &[&'static str]),
    least: usize,
    run: impl Fn(&mut Case) -> Result<(), BackupError>,
) -> Case {
    let before = [here, aside].concat();
    for owner in [false, true] {
        for loses_at in 1.. {
            let at = format!("{name}-{owner}-{loses_at}");
            let mut case = case(&at, owner, server(here, aside, loses_at));
            case.archive();
            let outcome = run(&mut case);
            if !case.server.lost_its_lock() {
                outcome.unwrap();
                assert!(loses_at > least, "{at}: too few moments");
                if owner {
                    return case;
                }
                break;
            }
            match outcome {
                Ok(()) => panic!("{at}: success without the lock"),
                Err(err) => nothing_is_lost(&case, &before, &err, &at),
            }
        }
    }
    unreachable!("the last run returns")
}

#[test]
fn a_restore_loses_nothing() {
    let restore = |case: &mut Case| case.restore_and_save().map(drop);
    let done = at_every_moment("fence", (&["D"], &[]), 12, restore);
    let rows = done.server.rows.lock().unwrap();
    assert_eq!(rows.here, BTreeSet::from(["R"]));
    assert_eq!(rows.dumped, BTreeSet::from(["D"]));
}

/// The undo is a step like the others: this is the moment that would drop `W`.
#[test]
fn a_restore_that_fails_loses_nothing() {
    let undone = |case: &mut Case| {
        case.tools.fails = Some("pg_restore");
        match case.restore_and_save().map(drop) {
            // Here the undo is the good end.
            Err(BackupError::NotRestored { .. }) => Ok(()),
            Ok(()) => panic!("restored without pg_restore"),
            other => other,
        }
    };
    let done = at_every_moment("fence-undo", (&["D"], &[]), 13, undone);
    let rows = done.server.rows.lock().unwrap();
    assert_eq!(rows.here, BTreeSet::from(["D"]));
}

/// It starts with what an earlier one left aside.
#[test]
fn a_restore_after_one_that_was_cut_off_loses_nothing() {
    let restore = |case: &mut Case| case.restore_and_save().map(drop);
    let done = at_every_moment("fence-left", (&[], &["D"]), 16, restore);
    let rows = done.server.rows.lock().unwrap();
    assert_eq!(rows.here, BTreeSet::from(["R"]));
}

#[test]
fn a_put_back_loses_nothing() {
    let put_back = |case: &mut Case| case.put_back().map(drop);
    let done = at_every_moment("fence-back", (&["N"], &["D"]), 9, put_back);
    let rows = done.server.rows.lock().unwrap();
    assert_eq!(rows.here, BTreeSet::from(["D"]));
    assert_eq!(rows.dumped, BTreeSet::from(["N"]));
    let done = at_every_moment("fence-empty", (&[], &["D"]), 3, put_back);
    let rows = done.server.rows.lock().unwrap();
    assert_eq!(rows.here, BTreeSet::from(["D"]));
}
