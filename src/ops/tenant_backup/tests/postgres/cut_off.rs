//! A restore that was cut off left the earlier data in the kept schema. Data without a copy is never
//! dropped, and nothing is decided for the operator.

use super::fakes::OTHER_RUN;
use super::*;
use crate::identity::MarkState;

/// The earlier three tables are aside; the tenant's schema holds `now` tables.
fn cut_off(now: i64) -> Server {
    Server {
        holds: Mutex::new(PgState {
            interrupted: true,
            mark: OTHER_RUN.to_owned(),
            ..tables(now)
        }),
        aside: Mutex::new(tables(3)),
        loads: tables(2),
        ..Server::default()
    }
}

#[test]
fn with_nothing_in_its_place_the_earlier_data_goes_back_before_the_next_restore() {
    let case = case("empty", false, cut_off(0));
    case.archive();
    case.restore("a-1.dump", true).unwrap();
    assert_eq!(
        case.steps(),
        [
            "end all sessions as tr_a",
            "put back as tr_a",
            "begin as tr_a",
            "finish as tr_a"
        ]
    );
    assert_eq!(case.holds(), tables(2));
}

/// The mark went aside with the data. That is no reason to refuse the ways out; a backup of what is
/// there would look like a good one.
#[test]
fn a_mark_that_is_aside_refuses_a_backup_but_not_the_restore_or_the_put_back() {
    let mut saved = case("mark-aside", false, cut_off(0));
    saved.app.mark = Some(MarkState::Unfinished);
    let err = saved.backup("a", 2).unwrap_err().to_string();
    assert!(err.contains("did not finish"), "{err}");
    assert!(saved.tools().is_empty());
    saved.put_back().unwrap();
    assert_eq!(saved.holds(), tables(3));

    let mut again = case("mark-aside-again", false, cut_off(0));
    again.app.mark = Some(MarkState::Unfinished);
    again.archive();
    again.restore("a-1.dump", true).unwrap();
    assert_eq!(again.holds(), tables(2));

    // What was moved aside is another tenant's: `--force` changes nothing about that.
    let mut foreign = case("mark-foreign", false, cut_off(0));
    foreign.app.mark = Some(MarkState::Other(crate::TenantId::new("b").ok()));
    foreign.archive();
    for err in [
        foreign.restore("a-1.dump", true).unwrap_err(),
        foreign.put_back().unwrap_err(),
        foreign.backup("a", 2).unwrap_err(),
    ] {
        assert!(err.to_string().contains("another tenant's"), "{err}");
    }
    assert!(foreign.steps().is_empty() && foreign.tools().is_empty());
}

/// The tenant was used after the cut off: its newer rows have no copy anywhere.
#[test]
fn with_newer_data_in_its_place_a_restore_and_a_backup_refuse_and_change_nothing() {
    let case = case("newer", false, cut_off(1));
    case.archive();
    for err in [
        case.restore("a-1.dump", true).unwrap_err(),
        case.backup("a", 2).unwrap_err(),
    ] {
        let text = err.to_string();
        assert!(matches!(err, BackupError::Refused(_)), "{text}");
        assert!(text.contains("tenancy_pro_before_restore"), "{text}");
        assert!(
            text.contains("tenant:restore a --put-back --confirm=a"),
            "{text}"
        );
    }
    let text = case.restore("a-1.dump", true).unwrap_err().to_string();
    assert!(text.contains("`public`"), "names both schemas: {text}");
    assert!(case.steps().is_empty() && case.tools().is_empty());
    assert_eq!(case.holds().relations, 1);
    assert_eq!(*case.server.aside.lock().unwrap(), tables(3));
}

#[test]
fn putting_back_first_saves_what_it_replaces() {
    let mut case = case("choice", false, cut_off(1));
    let report = case.put_back().unwrap();
    assert_eq!(report.replaced, Some(case.dir.join("a-9.dump")));
    assert!(report.lines()[1].contains("a-9.dump"));
    assert_eq!(case.tools(), ["pg_dump", "pg_restore --list"]);
    let steps = ["end all sessions as tr_a", "replace as tr_a"];
    assert_eq!(case.steps(), steps);
    assert_eq!(case.holds(), tables(3));
    let again = case.put_back().unwrap_err().to_string();
    assert!(again.contains("nothing to put back"), "{again}");

    // A backup that fails: nothing is dropped.
    case.tools.fails = Some("pg_dump");
    *case.server.holds.lock().unwrap() = cut_off(1).holds.into_inner().unwrap();
    let err = case.put_back().unwrap_err();
    assert!(
        matches!(err, BackupError::PreRestoreBackupFailed(_)),
        "{err}"
    );
    assert!(case.steps().is_empty());
}

#[test]
fn a_put_back_that_fails_says_where_the_data_is() {
    for now in [0, 1] {
        let server = Server {
            fails: Some("ALTER %s %s SET SCHEMA %I"),
            ..cut_off(now)
        };
        let case = case(&format!("stuck-{now}"), false, server);
        case.archive();
        let mut errors = vec![case.put_back().unwrap_err()];
        if now == 0 {
            errors.push(case.restore("a-1.dump", true).unwrap_err());
        }
        for err in errors {
            assert!(matches!(err, BackupError::KeptAside { .. }), "{err}");
            let text = err.to_string();
            assert!(text.contains("tenancy_pro_before_restore"), "{text}");
            // The kept schema is the only copy of the earlier data: the file is of what replaced it.
            assert!(err.pre_restore_backup().is_none(), "{err:?}");
            assert!(!text.contains("also in"), "{text}");
            assert!(
                !text.contains("earlier data is in the pre-restore"),
                "{text}"
            );
            let named =
                "a-9.dump is a backup of what the schema `public` holds now, not of the earlier";
            assert_eq!(text.contains(named), now == 1, "{text}");
            assert_eq!(text.contains("a-9.dump"), now == 1, "{text}");
        }
        assert_eq!(*case.server.aside.lock().unwrap(), tables(3));
    }
}

#[test]
fn a_restore_that_cannot_be_undone_says_so_and_can_be_put_back_later() {
    let mut case = case(
        "kept",
        false,
        Server {
            fails: Some("DROP %s"),
            ..holding()
        },
    );
    case.backup("a", 1).unwrap();
    case.tools.fails = Some("pg_restore");
    let err = case.restore("a-1.dump", false).unwrap_err();
    assert!(matches!(err, BackupError::KeptAside { .. }), "{err}");
    let err = case.backup("a", 2).unwrap_err().to_string();
    assert!(err.contains("cut off"), "{err}");
    assert_eq!(*case.server.aside.lock().unwrap(), tables(3));
}
