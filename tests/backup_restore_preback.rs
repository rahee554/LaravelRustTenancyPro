//! `tenant:restore` pre-restore backup: it runs after the dump was accepted and before the
//! client, its failure stops the restore, it never overwrites a file, and the tenant record is
//! read again after it.

mod backup_common;

use backup_common::*;
use laravel_rust_tenancy_pro::TenantStatus;
use laravel_rust_tenancy_pro::ops::backup::{BackupError, BackupSettings};

#[test]
fn a_status_that_turns_active_during_the_restore_is_refused() {
    let (d, settings) = with_dump("guard-flip");
    // Without the backup nothing runs at all.
    let admin = suspended().then_status(TenantStatus::Active);
    let runner = FakeRunner::new(DUMP_A);
    let outcome = run(&admin, &runner, &settings, &request("a", "a.sql"));
    assert!(
        matches!(outcome, Err(BackupError::TenantActive(_))),
        "{outcome:?}"
    );
    assert_eq!(admin.finds(), 2, "the record was read again");
    assert!(runner.calls().is_empty());
    // With the backup, the dump ran but the client did not.
    let admin = suspended().then_status(TenantStatus::Active);
    let outcome = run(
        &admin,
        &runner,
        &settings,
        &request("a", "a.sql").backup(backup_at(3)),
    );
    assert!(
        matches!(outcome, Err(BackupError::TenantActive(_))),
        "{outcome:?}"
    );
    assert_eq!(runner.programs(), ["mysqldump"]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_failed_backup_stops_the_restore_and_leaves_no_file() {
    let (d, settings) = with_dump("guard-backup-fails");
    let runner = FakeRunner::new(DUMP_A).failing("mysqldump");
    let outcome = run(
        &suspended(),
        &runner,
        &settings,
        &request("a", "a.sql").backup(backup_at(4)),
    );
    assert!(
        matches!(&outcome, Err(BackupError::PreRestoreBackupFailed(why)) if why.contains("mysqldump")),
        "{outcome:?}"
    );
    assert!(!outcome.unwrap_err().to_string().contains(PASSWORD_A));
    assert_eq!(runner.programs(), ["mysqldump"], "the client never ran");
    assert_eq!(listing(&d), ["a.sql"], "no .sql or .partial left");
    let _ = std::fs::remove_dir_all(&d);
}

/// A load is not one transaction: a client that fails or is killed part-way leaves some tables new
/// and some old, so the error must say so and name the file that has the earlier data.
#[test]
fn a_load_that_fails_or_is_killed_says_the_database_may_be_partly_restored() {
    let (d, mut settings) = with_dump("guard-load-fails");
    settings.timeout = std::time::Duration::from_secs(7200);
    let failing = FakeRunner::new(DUMP_A).failing("mysql");
    let late = FakeRunner::new(DUMP_A).too_slow("mysql");
    for (runner, at, reason) in [
        (failing, 21, "simulated failure"),
        (late, 22, "ran longer than 7200 seconds"),
    ] {
        let with_backup = request("a", "a.sql").backup(backup_at(at));
        let err = run(&suspended(), &runner, &settings, &with_backup).unwrap_err();
        let expected = d.join(format!("a-{at}.sql"));
        assert!(
            matches!(&err, BackupError::RestoreFailed { pre_restore_backup: Some(file), .. }
                if *file == expected),
            "{err:?}"
        );
        let text = err.to_string();
        for part in [reason, "partly restored", &expected.display().to_string()] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(expected.exists(), "the backup is kept");

        let err = run(&suspended(), &runner, &settings, &request("a", "a.sql")).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("No pre-restore backup was taken"), "{text}");
    }
    // Without a client nothing was loaded, so nothing is said about the data.
    let mut missing = FakeRunner::new(DUMP_A);
    missing.result = Err(());
    let err = run(&suspended(), &missing, &settings, &request("a", "a.sql")).unwrap_err();
    assert!(matches!(err, BackupError::ToolMissing(_)), "{err:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_existing_backup_name_is_never_overwritten() {
    let (d, settings) = with_dump("guard-backup-exists");
    std::fs::write(d.join("a-5.sql"), "earlier backup").unwrap();
    let runner = FakeRunner::new(DUMP_A);
    let outcome = run(
        &suspended(),
        &runner,
        &settings,
        &request("a", "a.sql").backup(backup_at(5)),
    );
    assert!(
        matches!(&outcome, Err(BackupError::PreRestoreBackupFailed(why)) if why.contains("already exists")),
        "{outcome:?}"
    );
    assert!(runner.calls().is_empty());
    assert_eq!(
        std::fs::read_to_string(d.join("a-5.sql")).unwrap(),
        "earlier backup"
    );
    assert_eq!(listing(&d), ["a-5.sql", "a.sql"]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_refused_dump_costs_no_backup() {
    let d = dir("guard-refused-dump");
    std::fs::write(
        d.join("g.sql"),
        format!("USE `tenant_a`;\nGRANT ALL ON *.* TO x;\n{TRAILER}"),
    )
    .unwrap();
    let settings = BackupSettings::new(&d);
    let runner = FakeRunner::new(DUMP_A);
    let outcome = run(
        &suspended(),
        &runner,
        &settings,
        &request("a", "g.sql").backup(backup_at(6)),
    );
    assert!(
        matches!(outcome, Err(BackupError::UnreadableDump(_))),
        "{outcome:?}"
    );
    assert!(runner.calls().is_empty(), "the scan ran before the backup");
    assert_eq!(listing(&d), ["g.sql"]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_suspended_tenant_is_backed_up_then_restored() {
    let (d, settings) = with_dump("guard-success");
    let runner = FakeRunner::new(DUMP_A);
    let report = run(
        &suspended(),
        &runner,
        &settings,
        &request("a", "a.sql").backup(backup_at(7)),
    )
    .unwrap();
    assert_eq!(runner.programs(), ["mysqldump", "mysql"], "backup first");
    let backup = report.pre_restore_backup.clone().expect("a backup path");
    assert_eq!(backup, d.join("a-7.sql"));
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), DUMP_A);
    assert_eq!(*runner.stdin_seen.lock().unwrap(), [DUMP_A]);
    assert!(!report.live);
    assert!(
        report
            .lines()
            .iter()
            .any(|l| l.contains("Pre-restore backup"))
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_active_tenant_with_live_is_backed_up_then_restored() {
    let (d, settings) = with_dump("guard-live");
    let runner = FakeRunner::new(DUMP_A);
    let report = run(
        &admin(TenantStatus::Active),
        &runner,
        &settings,
        &request("a", "a.sql").backup(backup_at(8)).live(true),
    )
    .unwrap();
    assert_eq!(runner.programs(), ["mysqldump", "mysql"]);
    assert!(report.live);
    assert!(report.pre_restore_backup.is_some());
    assert!(
        report
            .lines()
            .iter()
            .any(|l| l.starts_with("Warning: --live"))
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// Tables made after the backup must not stay: the `migrations` table goes back, and the next
/// migration would find them. Nothing is dropped before the dump was accepted and the data saved.
#[test]
fn the_database_is_emptied_right_before_the_load_and_never_for_a_refused_dump() {
    let (d, settings) = with_dump("guard-clear");
    let runner = FakeRunner::new(DUMP_A);
    let good = request("a", "a.sql").backup(backup_at(5));
    run(&suspended(), &runner, &settings, &good).unwrap();
    assert_eq!(runner.programs(), ["mysqldump", "mysql"]);
    let cleared = runner.cleared.lock().unwrap().clone();
    let [(1, clear)] = cleared.as_slice() else {
        panic!("once, between the backup and the load: {cleared:?}");
    };
    assert_eq!(clear.program, "mysql");
    assert!(clear.args.iter().any(|arg| arg == "--database=tenant_a"));
    let sql = clear.args.last().unwrap();
    for part in [
        "DROP TABLE",
        "DROP VIEW",
        "DROP SEQUENCE",
        "TABLE_SCHEMA = DATABASE()",
    ] {
        assert!(sql.contains(part), "{part}: {sql}");
    }
    assert!(!format!("{clear:?}").contains(PASSWORD_A));
    // "Not finished" is written before the first table goes, and stays until the load is done.
    let at = |text: &str| sql.find(text).unwrap_or_else(|| panic!("{text}: {sql}"));
    let begin = at("REPLACE INTO tenancy_identity (id, tenant_id) VALUES (2, 'a')");
    let unmarked = at("DELETE FROM tenancy_identity WHERE id = 1");
    assert!(begin < unmarked && unmarked < at("DROP VIEW"), "{sql}");
    assert_eq!(sql.matches("TABLE_NAME <> 'tenancy_identity'").count(), 3);
    assert_eq!(*runner.ended.lock().unwrap(), [2], "once, after the load");

    std::fs::write(d.join("cut.sql"), DUMP_A.replace("-- Dump completed", "--")).unwrap();
    let active = suspended().then_status(TenantStatus::Active);
    for (admin, runner, file) in [
        (suspended(), FakeRunner::new(DUMP_A), "cut.sql"),
        (active, FakeRunner::new(DUMP_A), "a.sql"),
        // The backup made first is no way back.
        (suspended(), FakeRunner::new("half a dump"), "a.sql"),
        (
            suspended(),
            FakeRunner::new(DUMP_A).failing("mysqldump"),
            "a.sql",
        ),
    ] {
        let request = request("a", file).backup(backup_at(6));
        run(&admin, &runner, &settings, &request).unwrap_err();
        assert!(runner.cleared.lock().unwrap().is_empty(), "{file}");
        let _ = std::fs::remove_file(d.join("a-6.sql"));
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A failed load leaves "not finished"; and a restore that cannot say it is finished has failed.
#[test]
fn a_restore_is_finished_only_after_the_whole_load() {
    let (d, settings) = with_dump("guard-end");
    let good = request("a", "a.sql").backup(None);
    for (fails, ended) in [("mysql", 0), ("clear", 0), ("end", 1)] {
        let runner = FakeRunner::new(DUMP_A).failing(fails);
        let err = run(&suspended(), &runner, &settings, &good).unwrap_err();
        assert!(matches!(err, BackupError::RestoreFailed { .. }), "{err}");
        assert_eq!(runner.ended.lock().unwrap().len(), ended, "{fails}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// A half-emptied database gets no dump on top; the error names the backup that brings it back.
#[test]
fn when_the_database_cannot_be_emptied_nothing_is_loaded() {
    let (d, settings) = with_dump("guard-clear-fails");
    let runner = FakeRunner::new(DUMP_A).failing("clear");
    let good = request("a", "a.sql").backup(backup_at(5));
    let err = run(&suspended(), &runner, &settings, &good).unwrap_err();
    assert_eq!(runner.programs(), ["mysqldump"], "no load");
    let BackupError::RestoreFailed {
        pre_restore_backup: Some(saved),
        ..
    } = &err
    else {
        panic!("{err}");
    };
    assert!(saved.is_file() && err.to_string().contains("empty or partly restored"));
    let _ = std::fs::remove_dir_all(&d);
}
