//! `tenant:restore` live-tenant guard: `--confirm`, the tenant record, `--live` and the
//! pre-restore backup. Every refusal reaches no client; most reach no tool at all.

mod backup_common;

use backup_common::*;
use laravel_rust_tenancy_pro::TenantStatus;
use laravel_rust_tenancy_pro::ops::backup::{BackupError, BackupSettings};
use laravel_rust_tenancy_pro::ops::restore::{RestoreRequest, restore_tenant};

#[test]
fn a_missing_wrong_or_case_different_confirmation_is_refused_before_any_access() {
    // The directory does not exist: reaching it would be `UnsafePath`, not the confirmation.
    let settings = BackupSettings::new(std::env::temp_dir().join("af-guard-no-such-dir"));
    let admin = suspended();
    let runner = FakeRunner::new(DUMP_A);
    for confirm in [None, Some("b"), Some("A"), Some("a "), Some("")] {
        let mut req = RestoreRequest::new("a", "a.sql").backup(None);
        req.confirm = confirm;
        let outcome = run(&admin, &runner, &settings, &req);
        assert!(
            matches!(&outcome, Err(BackupError::ConfirmationRequired(id)) if id == "a"),
            "{confirm:?}: {outcome:?}"
        );
    }
    let err = run(
        &admin,
        &runner,
        &settings,
        &RestoreRequest::new("a", "a.sql"),
    )
    .unwrap_err();
    assert!(err.to_string().contains("--confirm=a"), "{err}");
    assert_eq!(admin.finds(), 0, "the tenant record was never read");
    assert!(runner.calls().is_empty());
}

#[test]
fn live_without_the_pre_restore_backup_is_refused() {
    let (d, settings) = with_dump("guard-live-nobackup");
    let admin = admin(TenantStatus::Active);
    let runner = FakeRunner::new(DUMP_A);
    let outcome = run(
        &admin,
        &runner,
        &settings,
        &request("a", "a.sql").live(true),
    );
    assert!(
        matches!(outcome, Err(BackupError::LiveNeedsBackup)),
        "{outcome:?}"
    );
    assert_eq!(admin.finds(), 0);
    assert!(runner.calls().is_empty());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_active_tenant_is_refused_without_live_even_for_a_valid_dump() {
    let (d, settings) = with_dump("guard-active");
    let admin = admin(TenantStatus::Active);
    let runner = FakeRunner::new(DUMP_A);
    for backup in [None, backup_at(1)] {
        let outcome = run(
            &admin,
            &runner,
            &settings,
            &request("a", "a.sql").backup(backup),
        );
        assert!(
            matches!(&outcome, Err(BackupError::TenantActive(id)) if id == "a"),
            "{outcome:?}"
        );
    }
    assert!(runner.calls().is_empty());
    assert_eq!(listing(&d), ["a.sql"], "no backup was written");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn not_servable_statuses_restore_without_live() {
    for status in [
        TenantStatus::Suspended,
        TenantStatus::Inactive,
        TenantStatus::Blocked,
    ] {
        let (d, settings) = with_dump(&format!("guard-status-{status:?}"));
        let runner = FakeRunner::new(DUMP_A);
        let report = run(&admin(status), &runner, &settings, &request("a", "a.sql"))
            .unwrap_or_else(|e| panic!("{status:?}: {e}"));
        assert!(!report.live);
        assert_eq!(runner.programs(), ["mysql"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn an_unknown_tenant_record_a_mismatch_or_the_central_database_is_refused() {
    let (d, settings) = with_dump("guard-target");
    let runner = FakeRunner::new(DUMP_A);
    let req = RestoreRequest::new("a", "a.sql").confirmed("a");
    // The backend knows `a`, the admin store does not: fail closed.
    let unknown = Admin::with(&[("b", "tenant_b", TenantStatus::Suspended)]);
    let outcome = run(&unknown, &runner, &settings, &req);
    assert!(
        matches!(&outcome, Err(BackupError::UnknownTenant(id)) if id == "a"),
        "{outcome:?}"
    );
    let moved = Admin::with(&[("a", "tenant_x", TenantStatus::Suspended)]);
    let outcome = run(&moved, &runner, &settings, &req);
    assert!(
        matches!(&outcome, Err(BackupError::TargetMismatch { record, connection })
            if record == "tenant_x" && connection == "tenant_a"),
        "{outcome:?}"
    );
    // The record names the central database (compared without case).
    let central = Admin::with(&[("a", "CENTRAL_DB", TenantStatus::Suspended)]);
    let outcome = run(&central, &runner, &settings, &req);
    assert!(
        matches!(&outcome, Err(BackupError::CentralDatabase(_))),
        "{outcome:?}"
    );
    assert!(runner.calls().is_empty());
    assert_eq!(listing(&d), ["a.sql"]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_connection_to_the_central_database_is_refused() {
    let d = dir("guard-central-conn");
    let dump = DUMP_A.replace("tenant_a", CENTRAL);
    std::fs::write(d.join("c.sql"), dump).unwrap();
    let settings = BackupSettings::new(&d);
    let runner = FakeRunner::new(DUMP_A);
    let admin = Admin::with(&[("c", CENTRAL, TenantStatus::Suspended)]);
    let connections = Connections(std::collections::BTreeMap::from([(
        "c",
        database(CENTRAL, "pw-central"),
    )]));
    let outcome = block_on(restore_tenant(
        &Backend(vec!["c"]),
        &connections,
        &admin,
        &runner,
        &settings,
        &request("c", "c.sql"),
    ));
    assert!(
        matches!(&outcome, Err(BackupError::CentralDatabase(name)) if name == CENTRAL),
        "{outcome:?}"
    );
    assert!(runner.calls().is_empty());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_backend_error_reading_the_record_fails_closed() {
    let (d, settings) = with_dump("guard-broken");
    let runner = FakeRunner::new(DUMP_A);
    let outcome = run(
        &suspended().broken(),
        &runner,
        &settings,
        &request("a", "a.sql"),
    );
    assert!(
        matches!(outcome, Err(BackupError::Backend(_))),
        "{outcome:?}"
    );
    assert!(runner.calls().is_empty());
    let _ = std::fs::remove_dir_all(&d);
}
