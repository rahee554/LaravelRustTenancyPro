//! BACKUP-001: each tenant is backed up and restored alone, and no credential reaches a file,
//! an error or the argument list. A fake runner stands in for mysqldump and mysql.

mod backup_common;

use std::collections::BTreeMap;

use backup_common::*;
use laravel_rust_tenancy_pro::ops::backup::{BackupError, BackupSettings, backup_tenant};

#[test]
fn backup_dumps_only_the_named_tenants_database_without_leaking_credentials() {
    let d = dir("one");
    let runner = FakeRunner::new(DUMP_A).watching(&d);
    let report = block_on(backup_tenant(
        &Backend(vec!["a", "b"]),
        &connections(),
        &runner,
        &BackupSettings::new(&d),
        "a",
        1700000000,
    ))
    .unwrap();
    assert_eq!(report.file, d.join("a-1700000000.sql"));
    let calls = runner.calls();
    assert_eq!(calls.len(), 1, "one dump, one tenant");
    // While the tool ran the dump had a partial name; only afterwards it got its final one.
    assert_eq!(
        runner.listings.lock().unwrap()[0],
        ["a-1700000000.sql.partial"]
    );
    assert_eq!(listing(&d), ["a-1700000000.sql"]);
    assert_eq!(calls[0].args.last().unwrap(), "tenant_a");
    assert!(
        !calls[0]
            .args
            .iter()
            .any(|a| a.contains("tenant_b") || a.contains(PASSWORD_A))
    );
    assert!(!format!("{:?}", calls[0]).contains(PASSWORD_A));
    // Fake-output check: the backup holds exactly what the tool wrote, byte for byte. The code
    // adds nothing to it, so a credential could only come from the tool itself; the password is
    // handed to the runner for a private option file only (asserted above on argv and Debug).
    assert_eq!(std::fs::read_to_string(&report.file).unwrap(), DUMP_A);
    assert!(!report.lines().join("\n").contains(PASSWORD_A));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn unknown_tenant_missing_dir_missing_tool_and_bad_id_fail_closed() {
    let d = dir("fail");
    let settings = BackupSettings::new(&d);
    let ok = FakeRunner::new(DUMP_A);
    let backup = |id: &str, s: &BackupSettings, r: &FakeRunner| {
        block_on(backup_tenant(
            &Backend(vec!["a"]),
            &connections(),
            r,
            s,
            id,
            1,
        ))
    };
    assert!(matches!(
        backup("zzz", &settings, &ok),
        Err(BackupError::UnknownTenant(_))
    ));
    assert!(matches!(
        backup("../a", &settings, &ok),
        Err(BackupError::InvalidTenantId)
    ));
    // Known to the backend but no connection details: no fallback.
    let none = Connections(BTreeMap::new());
    let err = block_on(backup_tenant(
        &Backend(vec!["a"]),
        &none,
        &ok,
        &settings,
        "a",
        1,
    ))
    .unwrap_err();
    assert!(matches!(err, BackupError::NoConnection(_)));
    let missing_dir = BackupSettings::new(d.join("nope"));
    assert!(backup("a", &missing_dir, &ok).is_err());
    assert!(ok.calls().is_empty(), "no tool ran for any refused request");
    let mut gone = FakeRunner::new(DUMP_A);
    gone.result = Err(());
    assert!(matches!(
        backup("a", &settings, &gone),
        Err(BackupError::ToolMissing(_))
    ));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn failed_dump_leaves_no_partial_file() {
    let d = dir("partial");
    let mut runner = FakeRunner::new("partial");
    runner.result = Ok(false);
    let err = block_on(backup_tenant(
        &Backend(vec!["a"]),
        &connections(),
        &runner,
        &BackupSettings::new(&d),
        "a",
        5,
    ))
    .unwrap_err();
    assert!(matches!(err, BackupError::ToolFailed { .. }));
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn existing_backup_is_never_overwritten_or_deleted() {
    let d = dir("collide");
    let existing = d.join("a-5.sql");
    std::fs::write(&existing, "precious").unwrap();
    let runner = FakeRunner::new(DUMP_A);
    let result = block_on(backup_tenant(
        &Backend(vec!["a"]),
        &connections(),
        &runner,
        &BackupSettings::new(&d),
        "a",
        5,
    ));
    assert!(
        matches!(result, Err(BackupError::AlreadyExists)),
        "{result:?}"
    );
    assert!(runner.calls().is_empty(), "the tool must not run");
    assert_eq!(std::fs::read_to_string(&existing).unwrap(), "precious");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_failed_dump_never_deletes_an_earlier_backup_with_the_same_name() {
    // Regression: a collision used to fall through to the cleanup that removes the file.
    let d = dir("collide-fail");
    let existing = d.join("a-7.sql");
    std::fs::write(&existing, "precious").unwrap();
    for result in [Ok(false), Err(())] {
        let mut runner = FakeRunner::new("partial");
        runner.result = result;
        let outcome = block_on(backup_tenant(
            &Backend(vec!["a"]),
            &connections(),
            &runner,
            &BackupSettings::new(&d),
            "a",
            7,
        ));
        assert!(
            matches!(outcome, Err(BackupError::AlreadyExists)),
            "{outcome:?}"
        );
        assert!(runner.calls().is_empty());
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "precious");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_real_runner_reports_a_missing_tool_without_blocking_or_leaving_a_file() {
    let d = dir("system-runner");
    let mut settings = BackupSettings::new(&d);
    settings.dump_program = "tenancy-pro-no-such-dump-tool".to_owned();
    let outcome = block_on(backup_tenant(
        &Backend(vec!["a"]),
        &connections(),
        &laravel_rust_tenancy_pro::ops::backup::SystemRunner,
        &settings,
        "a",
        9,
    ));
    assert!(
        matches!(outcome, Err(BackupError::ToolMissing(_))),
        "{outcome:?}"
    );
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_dump_without_the_completion_line_is_never_published() {
    // The tool "succeeded" but the file is cut short: it must not get a `.sql` name.
    let d = dir("no-trailer");
    let runner = FakeRunner::new(
        "-- Host: x    Database: tenant_a
USE `tenant_a`;
INSERT INTO t VALUES (1);
",
    );
    let outcome = block_on(backup_tenant(
        &Backend(vec!["a"]),
        &connections(),
        &runner,
        &BackupSettings::new(&d),
        "a",
        11,
    ));
    assert!(
        matches!(outcome, Err(BackupError::Incomplete)),
        "{outcome:?}"
    );
    assert!(
        listing(&d).is_empty(),
        "neither a final nor a partial file is left"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_cancelled_backup_leaves_no_final_name_and_removes_its_partial_file() {
    let d = dir("cancel");
    let backend = Backend(vec!["a"]);
    let conns = connections();
    let settings = BackupSettings::new(&d);
    let mut fut = Box::pin(backup_tenant(
        &backend,
        &conns,
        &HangingRunner,
        &settings,
        "a",
        13,
    ));
    assert!(!poll_once(&mut fut), "the hanging tool never finishes");
    // Mid-run: only the partial name exists, holding what the tool had written.
    assert_eq!(listing(&d), ["a-13.sql.partial"]);
    assert_eq!(
        std::fs::read_to_string(d.join("a-13.sql.partial")).unwrap(),
        "-- half a dump
"
    );
    drop(fut); // the caller gives up
    assert!(listing(&d).is_empty(), "{:?}", listing(&d));
    assert!(!d.join("a-13.sql").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_stale_partial_file_blocks_a_second_backup_and_is_not_deleted() {
    let d = dir("stale");
    std::fs::write(d.join("a-21.sql.partial"), "someone else's run").unwrap();
    let runner = FakeRunner::new(DUMP_A);
    let outcome = block_on(backup_tenant(
        &Backend(vec!["a"]),
        &connections(),
        &runner,
        &BackupSettings::new(&d),
        "a",
        21,
    ));
    assert!(
        matches!(outcome, Err(BackupError::AlreadyExists)),
        "{outcome:?}"
    );
    assert!(runner.calls().is_empty());
    assert_eq!(
        std::fs::read_to_string(d.join("a-21.sql.partial")).unwrap(),
        "someone else's run"
    );
    let _ = std::fs::remove_dir_all(&d);
}
