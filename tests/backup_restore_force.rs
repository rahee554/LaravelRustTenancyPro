//! SEC-M4: `tenant:restore --force` relaxes only the header comparison. A qualified name or a
//! database switch in a statement is refused with and without `--force`, and the client never runs.

mod backup_common;

use backup_common::*;
use laravel_rust_tenancy_pro::ops::backup::{BackupError, BackupSettings};
use laravel_rust_tenancy_pro::ops::restore::restore_tenant;

fn restore(
    settings: &BackupSettings,
    runner: &FakeRunner,
    file: &str,
    force: bool,
) -> Result<(), BackupError> {
    block_on(restore_tenant(
        &Backend(vec!["a"]),
        &connections(),
        &suspended(),
        runner,
        settings,
        &request("a", file).forced(force),
    ))
    .map(drop)
}

#[test]
fn a_qualified_name_for_another_database_is_refused_even_when_forced() {
    let d = dir("m4-qualified");
    let body = "INSERT INTO other.t VALUES (1);\n";
    let tail = DUMP_A.replace("INSERT INTO t VALUES (1);\n", body);
    let switch = DUMP_A.replace("USE `tenant_a`;\n", "USE `tenant_a`;\nUSE `other`;\n");
    std::fs::write(d.join("q.sql"), tail).unwrap();
    std::fs::write(d.join("s.sql"), switch).unwrap();
    let settings = BackupSettings::new(&d);
    let runner = FakeRunner::new("");
    // Without --force the name comparison refuses first; with it, the statement checks still do.
    for file in ["q.sql", "s.sql"] {
        let plain = restore(&settings, &runner, file, false);
        assert!(
            matches!(plain, Err(BackupError::DatabaseMismatch { .. })),
            "{file}: {plain:?}"
        );
    }
    let q = restore(&settings, &runner, "q.sql", true);
    assert!(
        matches!(q, Err(BackupError::ForeignReference { .. })),
        "qualified --force: {q:?}"
    );
    let s = restore(&settings, &runner, "s.sql", true);
    assert!(
        matches!(s, Err(BackupError::ForeignSwitch { .. })),
        "switch --force: {s:?}"
    );
    assert!(runner.calls().is_empty(), "the client never ran");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn force_still_relaxes_the_header_comparison() {
    let d = dir("m4-header");
    // The header comment names another database; every statement targets the tenant's own.
    let text = DUMP_A.replace("Database: tenant_a", "Database: tenant_b");
    std::fs::write(d.join("h.sql"), text).unwrap();
    let settings = BackupSettings::new(&d);
    let runner = FakeRunner::new("");
    let refused = restore(&settings, &runner, "h.sql", false);
    assert!(
        matches!(refused, Err(BackupError::DatabaseMismatch { .. })),
        "{refused:?}"
    );
    assert!(runner.calls().is_empty(), "refused before the client");
    restore(&settings, &runner, "h.sql", true).expect("--force passes the header check");
    assert_eq!(runner.calls().len(), 1, "the client ran once");
    let _ = std::fs::remove_dir_all(&d);
}

/// `NEW`/`OLD` name a row only in an expression of a trigger body. Where a table belongs they are a
/// database, refused with `--allow-routines`, `--force` or not.
#[test]
fn a_database_called_new_or_old_in_a_trigger_body_is_refused_even_when_forced() {
    let d = dir("m4-row-alias");
    let mut settings = BackupSettings::new(&d);
    settings.routines = true;
    let runner = FakeRunner::new("");
    let dump = |body: &str| {
        let trigger = format!("CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW {body};\n");
        DUMP_A.replace("INSERT INTO t VALUES (1);\n", &trigger)
    };
    for body in [
        "INSERT INTO new.audit VALUES (1)",
        "INSERT INTO b SELECT a FROM old.t",
        "UPDATE new.t SET a = 1",
        "DELETE FROM old.t",
        "INSERT INTO b SELECT 1 FROM a, new.t",
    ] {
        std::fs::write(d.join("n.sql"), dump(body)).unwrap();
        let plain = restore(&settings, &runner, "n.sql", false);
        assert!(
            matches!(plain, Err(BackupError::DatabaseMismatch { .. })),
            "{body}: {plain:?}"
        );
        let forced = restore(&settings, &runner, "n.sql", true);
        assert!(
            matches!(forced, Err(BackupError::ForeignReference { .. })),
            "{body} --force: {forced:?}"
        );
    }
    assert!(runner.calls().is_empty(), "the client never ran");
    std::fs::write(d.join("n.sql"), dump("SET NEW.a = OLD.a")).unwrap();
    restore(&settings, &runner, "n.sql", false).expect("row references are accepted");
    assert_eq!(runner.calls().len(), 1, "the client ran once");
    let _ = std::fs::remove_dir_all(&d);
}
