use super::*;
use crate::fake_backend::{FakeBackend, block_on};

fn backend() -> FakeBackend {
    FakeBackend::default()
        .central(&["c1"], &["c1"])
        .tenant("a", "a.example.com", &["core_1", "inv_1"], &["core_1"])
        .tenant("b", "b.example.com", &["core_1", "inv_1"], &["core_1"])
        .seeders(Target::Tenant("a".into()), &["inventory"])
}

#[test]
fn migrate_runs_only_the_named_tenant_and_reports_before_and_after() {
    let store = backend();
    let report = block_on(migrate_tenant(&store, "A.Example.com", false)).unwrap();
    assert_eq!(report.before, vec!["inv_1"]);
    assert!(report.after.is_empty());
    assert_eq!(store.row_count(&Target::Tenant("a".into())), 2);
    assert_eq!(
        store.row_count(&Target::Tenant("b".into())),
        1,
        "other tenant untouched"
    );
    assert_eq!(store.row_count(&Target::Central), 1, "central untouched");
    let text = report.lines().join("\n");
    assert!(text.contains("Pending before: inv_1"), "{text}");
    assert!(text.contains("Pending after: none"), "{text}");
}

#[test]
fn dry_run_writes_nothing_row_count_is_unchanged() {
    let store = backend();
    let rows_before = store.total_rows();
    let report = block_on(migrate_tenant(&store, "a.example.com", true)).unwrap();
    assert_eq!(store.total_rows(), rows_before);
    assert_eq!(store.writes(), 0);
    assert_eq!(report.before, vec!["inv_1"]);
    assert_eq!(report.after, vec!["inv_1"]);
    assert!(report.lines().join("\n").contains("nothing was written"));
}

#[test]
fn up_to_date_tenant_is_a_no_op() {
    let store = FakeBackend::default().tenant("a", "a.example.com", &["core_1"], &["core_1"]);
    let report = block_on(migrate_tenant(&store, "a.example.com", false)).unwrap();
    assert_eq!(store.writes(), 0);
    assert!(report.before.is_empty() && report.after.is_empty());
}

#[test]
fn unknown_or_invalid_domain_fails_closed_without_writing() {
    let store = backend();
    let err = block_on(migrate_tenant(&store, "nobody.example.com", false)).unwrap_err();
    assert!(matches!(err, OpsError::UnknownDomain(_)), "{err}");
    let err = block_on(migrate_tenant(&store, "not a host", false)).unwrap_err();
    assert!(matches!(err, OpsError::Domain(_)), "{err}");
    assert_eq!(store.writes(), 0);
}

#[test]
fn check_is_read_only_and_reports_migrations_and_seeders() {
    let store = backend();
    let rows_before = store.total_rows();
    let entries = block_on(check(&store, Some("a.example.com"))).unwrap();
    assert_eq!(store.total_rows(), rows_before);
    assert_eq!(store.writes(), 0);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].migrations.pending, vec!["inv_1"]);
    assert_eq!(entries[0].seeders, vec!["inventory"]);
}

#[test]
fn check_without_domain_covers_central_and_every_tenant() {
    let store = backend();
    let entries = block_on(check(&store, None)).unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].target, Target::Central);
    assert_eq!(store.writes(), 0);
}

#[test]
fn mid_batch_failure_returns_backend_error_and_records_only_applied_names() {
    let store = FakeBackend::default()
        .tenant("a", "a.example.com", &["m1", "m2", "m3", "m4"], &["m1"])
        .fail_apply_after(1);
    let err = block_on(migrate_tenant(&store, "a.example.com", false)).unwrap_err();
    assert!(matches!(err, OpsError::Backend(_)), "{err}");
    assert_eq!(
        store.recorded(&Target::Tenant("a".into())),
        vec!["m1", "m2"]
    );
}

#[test]
fn rerun_after_failure_applies_only_the_remainder() {
    let store = FakeBackend::default()
        .tenant("a", "a.example.com", &["m1", "m2", "m3", "m4"], &["m1"])
        .fail_apply_after(1);
    block_on(migrate_tenant(&store, "a.example.com", false)).unwrap_err();
    store.heal_apply();
    let report = block_on(migrate_tenant(&store, "a.example.com", false)).unwrap();
    assert_eq!(report.before, vec!["m3", "m4"]);
    assert!(report.after.is_empty());
    assert_eq!(
        store.recorded(&Target::Tenant("a".into())),
        vec!["m1", "m2", "m3", "m4"]
    );
}

#[test]
fn migrate_tenant_returns_an_error_when_the_backend_fails() {
    let store = backend().fail_recorded();
    let err = block_on(migrate_tenant(&store, "a.example.com", false)).unwrap_err();
    assert!(matches!(err, OpsError::Backend(_)), "{err}");
    assert_eq!(store.writes(), 0);
}

#[test]
fn check_returns_an_error_when_the_backend_fails() {
    let store = backend().fail_recorded();
    let err = block_on(check(&store, Some("a.example.com"))).unwrap_err();
    assert!(matches!(err, OpsError::Backend(_)), "{err}");
    let err = block_on(check(&store, None)).unwrap_err();
    assert!(matches!(err, OpsError::Backend(_)), "{err}");
}

#[test]
fn tenant_with_several_domains_is_checked_once() {
    let store = backend().tenant("a", "a2.example.com", &["core_1", "inv_1"], &["core_1"]);
    let entries = block_on(check(&store, None)).unwrap();
    assert_eq!(entries.len(), 3, "central, a, b");
}

#[test]
fn applying_the_same_names_twice_records_no_duplicates() {
    let store = backend();
    let target = Target::Tenant("a".into());
    let names = vec!["inv_1".to_owned()];
    block_on(store.apply_migrations(&target, &names)).unwrap();
    let once = store.recorded(&target);
    assert_eq!(once, vec!["core_1", "inv_1"]);
    block_on(store.apply_migrations(&target, &names)).unwrap();
    assert_eq!(store.recorded(&target), once, "second call applies nothing");
    assert_eq!(store.row_count(&target), 2);
}
