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
