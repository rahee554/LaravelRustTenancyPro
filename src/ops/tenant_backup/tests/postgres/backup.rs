//! What a backup refuses to write, and the backup before a purge.

use super::fakes::lose_the_lock;
use super::*;
use crate::ops::delete::BeforeDrop;

fn with(state: PgState) -> Server {
    Server {
        holds: Mutex::new(state),
        ..Server::default()
    }
}

#[test]
fn a_backup_that_would_leave_data_out_is_not_written() {
    for (name, elsewhere, large_objects) in [("schemas", 1, 0), ("objects", 0, 1)] {
        let state = PgState {
            elsewhere,
            large_objects,
            ..tables(1)
        };
        let case = case(name, false, with(state));
        assert!(case.backup("a", 1).is_err(), "{name}");
        assert!(case.files().is_empty(), "{name}");
        assert!(case.tools().is_empty(), "{name}");
    }
}

/// `pg_dump` says it succeeded; the file says otherwise.
#[test]
fn an_archive_that_pg_restore_cannot_read_or_without_the_tables_is_no_backup() {
    let mut nothing = case("no-archive", false, with(tables(1)));
    nothing.tools.archive = b"";
    let err = nothing.backup("a", 1).unwrap_err();
    assert!(matches!(err, BackupError::DamagedBackup(_)), "{err}");
    assert!(nothing.files().is_empty());

    let mut unreadable = case("unreadable", false, with(tables(1)));
    unreadable.tools.fails = Some("pg_restore --list");
    let err = unreadable.backup("a", 1).unwrap_err();
    assert!(matches!(err, BackupError::ToolFailed { .. }), "{err}");
    assert!(unreadable.files().is_empty());

    let mut tableless = case("tableless", false, with(tables(1)));
    tableless.tools.list = ";\n5; 2615 2200 SCHEMA - public owner\n";
    let err = tableless.backup("a", 1).unwrap_err().to_string();
    assert!(err.contains("without any table"), "{err}");
    assert!(tableless.files().is_empty());
    *tableless.server.holds.lock().unwrap() = tables(0);
    tableless.backup("a", 1).expect("the tenant has none");
}

/// Another run may have emptied the schema while it was read.
#[test]
fn a_backup_that_lost_its_lock_is_thrown_away() {
    let mut case = case("lost-dump", false, holding());
    case.tools.then = Some(("pg_dump", lose_the_lock));
    let err = case.backup("a", 1).unwrap_err().to_string();
    assert!(err.contains("backup lock was lost"), "{err}");
    assert!(case.files().is_empty());
}

#[test]
fn what_cannot_be_moved_aside_is_refused_before_any_change() {
    for (name, ranges, elsewhere) in [("range", 1, 0), ("schema", 0, 1)] {
        let state = PgState {
            ranges,
            elsewhere,
            ..tables(1)
        };
        let case = case(name, false, with(state));
        case.archive();
        let err = case.restore("a-1.dump", true).unwrap_err();
        assert!(matches!(err, BackupError::Refused(_)), "{name}: {err}");
        assert!(case.steps().is_empty(), "{name}");
    }
}

/// What `tenant:purge-due` gets before it drops tenant `a`.
fn before_drop(case: &Case, at: u64) -> Result<Option<String>, String> {
    let (id, database) = (
        TenantId::new("a").unwrap(),
        DatabaseName::new("tenant_a").unwrap(),
    );
    case.with(|backups| {
        let hook = BackupTenantBeforeDrop::new(backups, at);
        let note = block_on(hook.before_drop(&id, &database)).map_err(|e| e.to_string());
        if note.is_ok() {
            let busy = OperationLock::acquire(&case.dir, &id);
            assert!(matches!(busy, Err(BackupError::Busy(_))), "held");
        }
        hook.after_drop(&id);
        OperationLock::acquire(&case.dir, &id).expect("free after the drop");
        note
    })
}

/// The backup is all that is left of a purged tenant, so it must be one that can be restored.
#[test]
fn a_tenant_whose_backup_could_not_be_restored_is_not_purged() {
    let range = PgState {
        ranges: 1,
        ..tables(1)
    };
    let ranged = case("purge-range", false, with(range));
    let why = before_drop(&ranged, 1).unwrap_err();
    assert!(why.contains("range type"), "{why}");
    assert!(why.contains("--no-backup"), "says the way out: {why}");
    assert!(ranged.files().is_empty());
    let warned = ranged.backup("a", 2).unwrap().warning.unwrap();
    assert!(warned.contains("cannot put this backup back"), "{warned}");

    let definer = PgState {
        routines: 1,
        definers: 1,
        ..tables(1)
    };
    let owned = case("purge-definer", true, with(definer.clone()));
    let why = before_drop(&owned, 1).unwrap_err();
    assert!(why.contains("SECURITY DEFINER"), "{why}");

    // It can be restored with a flag: purged, and the report says which.
    let own = case("purge-routines", false, with(definer));
    let note = before_drop(&own, 1).unwrap().unwrap();
    assert!(
        note.contains("a-1.dump") && note.contains("--allow-routines"),
        "{note}"
    );
}
