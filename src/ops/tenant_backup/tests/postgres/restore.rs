//! A restore that works, and one that fails at each of its steps.

use super::fakes::{OTHER_RUN, lose_the_lock};
use super::*;

const UNDONE: [&str; 3] = ["begin as tr_a", "end sessions as tr_a", "undo as tr_a"];

#[test]
fn a_backup_is_restored_and_only_then_the_earlier_data_goes() {
    for owner in [false, true] {
        let case = case(&format!("ok-{owner}"), owner, holding());
        let by = if owner { "owner" } else { "tr_a" };
        let report = case.backup("a", 1).unwrap();
        assert_eq!(report.file, case.dir.join("a-1.dump"));
        assert!(case.steps().is_empty(), "a backup changes nothing");
        assert_eq!(case.tools(), ["pg_dump", "pg_restore --list"]);
        let locked = [format!("taken as {by}"), "released".to_owned()];
        assert_eq!(case.server.lock.log(), locked, "a backup takes the lock");
        case.restore("a-1.dump", false).unwrap();
        let steps = [format!("begin as {by}"), format!("finish as {by}")];
        assert_eq!(case.steps(), steps);
        assert_eq!(case.tools(), ["pg_restore"]);
        assert_eq!(case.server.lock.log(), locked, "and so does a restore");
        assert_eq!(case.holds(), tables(2), "the archive's tables");
        assert_eq!(case.files(), ["a-1.dump", "a-1.dump.manifest"]);
    }
}

#[test]
fn a_failure_after_the_change_puts_the_earlier_data_back() {
    let mut tool = case("tool", false, holding());
    tool.tools.fails = Some("pg_restore");
    tool.backup("a", 1).unwrap();
    let err = tool.restore("a-1.dump", false).unwrap_err();
    assert!(matches!(err, BackupError::NotRestored { .. }), "{err}");
    let text = err.to_string();
    assert!(
        text.contains("[redacted]") && !text.contains("tenant-pw"),
        "{text}"
    );
    assert_eq!(tool.steps(), UNDONE);
    assert_eq!(tool.holds(), tables(3));

    let functions = case(
        "functions",
        false,
        Server {
            loads: PgState {
                routines: 1,
                ..tables(3)
            },
            ..holding()
        },
    );
    functions.backup("a", 1).unwrap();
    let err = functions.restore("a-1.dump", false).unwrap_err();
    assert!(err.to_string().contains("--allow-routines"), "{err}");
    assert_eq!(functions.steps(), UNDONE);
}

/// The last step is one transaction, so when it fails both schemas are still there.
#[test]
fn a_failed_last_step_puts_the_earlier_data_back() {
    let case = case(
        "finish",
        false,
        Server {
            fails: Some("DROP SCHEMA \"tenancy_pro_before_restore\" CASCADE"),
            ..holding()
        },
    );
    case.backup("a", 1).unwrap();
    let err = case.restore("a-1.dump", false).unwrap_err();
    assert!(matches!(err, BackupError::NotRestored { .. }), "{err}");
    let steps = [UNDONE[0], "finish as tr_a", UNDONE[1], UNDONE[2]];
    assert_eq!(case.steps(), steps);
    assert_eq!(case.holds(), tables(3));
}

#[test]
fn a_change_that_did_not_happen_is_not_undone() {
    let case = case(
        "begin",
        false,
        Server {
            fails: Some("CREATE SCHEMA"),
            ..holding()
        },
    );
    case.backup("a", 1).unwrap();
    case.tools();
    let err = case.restore("a-1.dump", false).unwrap_err();
    assert!(matches!(err, BackupError::NotRestored { .. }), "{err}");
    assert_eq!(case.steps(), UNDONE[..1]);
    assert!(case.tools().is_empty(), "pg_restore was not started");
    assert_eq!(case.holds(), tables(3));
}

/// The kept schema that is there after a failed first step is another run's: hands off.
#[test]
fn the_earlier_data_another_run_moved_is_left_to_that_run() {
    let case = case(
        "overtaken",
        false,
        Server {
            overtaken: true,
            ..holding()
        },
    );
    case.backup("a", 1).unwrap();
    let err = case.restore("a-1.dump", false).unwrap_err();
    assert!(matches!(&err, BackupError::Busy(id) if id == "a"), "{err}");
    assert_eq!(case.steps(), UNDONE[..1], "no undo");
    assert_eq!(case.holds().mark, OTHER_RUN);
    assert_eq!(*case.server.aside.lock().unwrap(), tables(3));
}

/// It must not undo itself either: the tenant can have been used since (`lost_lock`).
#[test]
fn a_restore_that_loses_its_lock_changes_nothing_more() {
    let mut own = case("lost", false, holding());
    own.tools.then = Some(("pg_restore", lose_the_lock));
    own.backup("a", 1).unwrap();
    let err = own.restore("a-1.dump", false).unwrap_err();
    assert!(matches!(err, BackupError::KeptAside { .. }), "{err}");
    let text = err.to_string();
    assert!(text.contains("backup lock was lost"), "{text}");
    assert!(text.contains("--put-back"), "{text}");
    assert_eq!(own.steps(), UNDONE, "the undo is refused");
    assert_eq!(own.holds().relations, 2);
    assert_eq!(*own.server.aside.lock().unwrap(), tables(3));
    own.put_back().unwrap();
    assert_eq!(own.holds(), tables(3), "the explicit way back");

    let mut other = case("lost-to", false, holding());
    other.tools.then = Some(("pg_restore", |server: &Server| {
        lose_the_lock(server);
        server.holds.lock().unwrap().mark = OTHER_RUN.to_owned();
    }));
    other.backup("a", 1).unwrap();
    let err = other.restore("a-1.dump", false).unwrap_err();
    assert!(matches!(err, BackupError::EarlierDataGone { .. }), "{err}");
    assert_eq!(other.steps(), UNDONE[..2], "no undo and no finish");
}

#[test]
fn a_lock_lost_after_the_first_step_starts_no_load() {
    let server = Server {
        loses_after: Some("begin"),
        ..holding()
    };
    let case = case("no-load", false, server);
    case.archive();
    let err = case.restore("a-1.dump", true).unwrap_err();
    assert!(matches!(err, BackupError::KeptAside { .. }), "{err}");
    assert!(case.tools().is_empty(), "pg_restore was not started");
    assert_eq!(*case.server.aside.lock().unwrap(), tables(3));
}

/// Only a tenant whose login owns its tables can do this, to itself.
#[test]
fn an_archive_that_removes_the_earlier_data_is_not_reported_as_harmless() {
    for tool_fails in [true, false] {
        let mut case = case(&format!("removed-{tool_fails}"), false, holding());
        case.tools.fails = tool_fails.then_some("pg_restore");
        case.tools.then = Some(("pg_restore", |server: &Server| {
            let mut holds = server.holds.lock().unwrap();
            (holds.interrupted, holds.mark) = (false, String::new());
        }));
        case.archive();
        let err = case.restore("a-1.dump", true).unwrap_err();
        assert!(matches!(err, BackupError::EarlierDataGone { .. }), "{err}");
        assert!(!err.to_string().contains("unchanged"), "{err}");
    }
}

#[test]
fn a_foreign_changed_or_empty_archive_is_refused_before_any_change() {
    let case = case("foreign", false, holding());
    case.backup("b", 1).unwrap();
    let err = case.restore("b-1.dump", false).unwrap_err();
    assert!(matches!(err, BackupError::OtherTenant { .. }), "{err}");
    std::fs::write(case.dir.join("b-1.dump"), b"PGDMP changed").unwrap();
    let err = case.restore("b-1.dump", true).unwrap_err();
    assert!(matches!(err, BackupError::DamagedBackup(_)), "{err}");
    std::fs::write(case.dir.join("a-2.dump"), b"PGDMP archive").unwrap();
    assert!(case.restore("a-2.dump", false).is_err(), "no manifest");
    std::fs::write(case.dir.join("a-3.dump"), b"DROP DATABASE x;").unwrap();
    assert!(case.restore("a-3.dump", true).is_err(), "not an archive");
    assert!(case.steps().is_empty());

    let nothing = super::case(
        "nothing",
        false,
        Server {
            loads: tables(0),
            ..holding()
        },
    );
    nothing.archive();
    let err = nothing.restore("a-1.dump", true).unwrap_err();
    assert!(err.to_string().contains("no table"), "{err}");
    assert_eq!(nothing.steps(), UNDONE);
}

#[test]
fn a_stop_before_the_change_leaves_everything() {
    let case = case("stop", false, holding());
    case.backup("a", 1).unwrap();
    case.stop.stop();
    let err = case.restore("a-1.dump", false).unwrap_err();
    assert!(matches!(err, BackupError::Cancelled), "{err}");
    assert!(case.steps().is_empty());
}

#[test]
fn while_another_run_has_the_lock_nothing_runs() {
    let case = case(
        "busy",
        false,
        Server {
            busy: true,
            ..holding()
        },
    );
    case.archive();
    let outcomes = [
        case.backup("a", 2).unwrap_err(),
        case.restore("a-1.dump", true).unwrap_err(),
        case.put_back().unwrap_err(),
    ];
    for err in outcomes {
        assert!(matches!(&err, BackupError::Busy(id) if id == "a"), "{err}");
    }
    assert!(case.tools().is_empty() && case.steps().is_empty());
    assert_eq!(case.files(), ["a-1.dump"]);
}
