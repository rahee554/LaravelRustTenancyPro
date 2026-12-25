//! CMD-001 core logic: create, show, drop and migrate-status through a fake port.

mod admin_common;

use admin_common::*;
use laravel_rust_tenancy_pro::ops::admin::{
    AdminError, CreateStep, create_tenant, drop_tenant, list_tenants, show_tenant, summary_lines,
};
use laravel_rust_tenancy_pro::secret::Secret;
use laravel_rust_tenancy_pro::tenant::TenantStatus;

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio_free_block_on(f)
}

fn tokio_free_block_on<F: std::future::Future>(f: F) -> F::Output {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

fn create(admin: &FakeAdmin, id: &str, domain: &str, db: &str) -> Result<(), AdminError> {
    block_on(create_tenant(
        admin,
        id,
        domain,
        db,
        None,
        Some("ops_user".to_owned()),
        Secret::new("hunter2-secret"),
    ))
    .map(|_| ())
}

#[test]
fn create_validates_and_registers_with_a_normalised_domain() {
    let admin = FakeAdmin::default();
    create(&admin, "acme", "ACME.Example.COM", "tenant_acme").unwrap();
    assert_eq!(*admin.created.lock().unwrap(), vec!["acme".to_owned()]);
    assert_eq!(*admin.passwords.lock().unwrap(), vec!["hunter2-secret"]);
}

#[test]
fn create_refuses_bad_input_duplicates_and_the_central_database() {
    let admin = FakeAdmin::default().with(summary(
        "a",
        TenantStatus::Active,
        "a.example.com",
        "tenant_a",
    ));
    assert!(create(&admin, "Bad Id", "b.example.com", "tenant_b").is_err());
    assert!(create(&admin, "b", "not a host!", "tenant_b").is_err());
    assert!(create(&admin, "b", "b.example.com", "x; DROP DATABASE y").is_err());
    assert!(create(&admin, "b", "b.example.com", CENTRAL).is_err());
    assert!(create(&admin, "b", "b.example.com", "CENTRAL_DB").is_err());
    assert!(create(&admin, "a", "b.example.com", "tenant_b").is_err());
    assert!(create(&admin, "b", "A.Example.com", "tenant_b").is_err());
    assert!(create(&admin, "b", "b.example.com", "tenant_a").is_err());
    assert_eq!(admin.writes(), 0, "every refusal is a no-op");
}

#[test]
fn show_and_list_never_contain_credentials() {
    let admin = FakeAdmin::default()
        .with(summary("b", TenantStatus::Suspended, "b.x.com", "tenant_b"))
        .with(summary("a", TenantStatus::Active, "a.x.com", "tenant_a"));
    let shown = block_on(show_tenant(&admin, "a")).unwrap();
    let text = summary_lines(&shown).join("\n");
    for want in [
        "Tenant: a",
        "Status: active",
        "a.x.com",
        "db.internal",
        "tenant_a",
    ] {
        assert!(text.contains(want), "{text}");
    }
    assert!(!text.to_lowercase().contains("password"));
    assert!(matches!(
        block_on(show_tenant(&admin, "zzz")),
        Err(AdminError::Unknown(_))
    ));
    let ids: Vec<String> = block_on(list_tenants(&admin))
        .unwrap()
        .iter()
        .map(|t| t.id.to_string())
        .collect();
    assert_eq!(ids, ["a", "b"]);
}

fn drop_of(admin: &FakeAdmin, id: &str, confirm: Option<&str>) -> Result<(), AdminError> {
    block_on(drop_tenant(admin, id, confirm)).map(|_| ())
}

#[test]
fn drop_needs_exact_confirmation_a_known_tenant_and_a_non_active_status() {
    let admin = FakeAdmin::default()
        .with(summary(
            "live",
            TenantStatus::Active,
            "l.x.com",
            "tenant_live",
        ))
        .with(summary(
            "old",
            TenantStatus::Suspended,
            "o.x.com",
            "tenant_old",
        ))
        .with(summary("evil", TenantStatus::Blocked, "e.x.com", CENTRAL));
    assert!(matches!(
        drop_of(&admin, "old", None),
        Err(AdminError::ConfirmationRequired(_))
    ));
    assert!(drop_of(&admin, "old", Some("ol")).is_err());
    assert!(drop_of(&admin, "old", Some("OLD")).is_err());
    assert!(matches!(
        drop_of(&admin, "live", Some("live")),
        Err(AdminError::Active(_))
    ));
    assert!(matches!(
        drop_of(&admin, "ghost", Some("ghost")),
        Err(AdminError::Unknown(_))
    ));
    assert!(matches!(
        drop_of(&admin, "evil", Some("evil")),
        Err(AdminError::DatabaseInUse(_))
    ));
    assert_eq!(admin.writes(), 0, "no drop call on any refusal");
    drop_of(&admin, "old", Some("old")).unwrap();
    assert_eq!(
        *admin.dropped.lock().unwrap(),
        vec![("old".to_owned(), "tenant_old".to_owned())]
    );
}

fn create_acme(admin: &FakeAdmin) -> Result<(), AdminError> {
    create(admin, "acme", "acme.example.com", "tenant_acme")
}

fn assert_clean(admin: &FakeAdmin) {
    assert!(!admin.has_record("acme"), "no row left behind");
    assert!(
        admin.databases.lock().unwrap().is_empty(),
        "no database left behind"
    );
    assert!(admin.provisioning_ids.lock().unwrap().is_empty());
}

#[test]
fn create_runs_the_steps_in_the_adr_0008_order() {
    let admin = FakeAdmin::default();
    create_acme(&admin).unwrap();
    assert_eq!(
        *admin.log.lock().unwrap(),
        vec![
            "reserve:acme",
            "create-db:tenant_acme",
            "migrate:tenant_acme",
            "finish:acme"
        ]
    );
    assert!(admin.has_record("acme"));
    assert!(admin.provisioning_ids.lock().unwrap().is_empty());
    assert!(matches!(create_acme(&admin), Err(AdminError::Exists(_))));
}

#[test]
fn a_failure_at_each_step_rolls_back_completely_and_a_retry_succeeds() {
    for (step, expect_rollback_log) in [
        ("reserve", vec![]),
        (
            "database_exists",
            vec!["reserve:acme", "rollback-release:acme"],
        ),
        // A create that fails having made nothing. One that fails after making something is never
        // rolled back by a drop: tests/admin_create_database_failure.rs.
        (
            "create_database_early",
            vec!["reserve:acme", "rollback-release:acme"],
        ),
        (
            "migrate",
            vec![
                "reserve:acme",
                "create-db:tenant_acme",
                "migrate:tenant_acme",
                "rollback-drop-db:tenant_acme",
                "rollback-release:acme",
            ],
        ),
        (
            "finish",
            vec![
                "reserve:acme",
                "create-db:tenant_acme",
                "migrate:tenant_acme",
                "rollback-drop-db:tenant_acme",
                "rollback-release:acme",
            ],
        ),
    ] {
        let admin = FakeAdmin::default().failing_at(step);
        let err = create_acme(&admin).unwrap_err();
        let AdminError::CreateFailed {
            leftovers, cause, ..
        } = &err
        else {
            panic!("{step}: {err:?}");
        };
        assert!(leftovers.is_empty(), "{step}");
        assert!(!cause.contains("hunter2-secret"), "{step}: {cause}");
        assert!(!err.to_string().contains("hunter2-secret"), "{step}");
        assert_eq!(*admin.log.lock().unwrap(), expect_rollback_log, "{step}");
        assert_clean(&admin);
        create_acme(&admin).unwrap_or_else(|e| panic!("retry after {step}: {e}"));
        assert!(admin.has_record("acme"));
    }
}

/// The last step reports an error although it may have applied (a lost reply).
#[test]
fn a_last_step_with_an_unknown_outcome_drops_nothing() {
    // The row says the tenant is finished, so the create succeeded.
    let admin = FakeAdmin::default().failing_at("finish_reply");
    create_acme(&admin).unwrap();
    // The row cannot be read: everything stays and is reported.
    for step in ["finish", "finish_reply"] {
        let admin = FakeAdmin::default()
            .failing_at(step)
            .failing_at("provisioning");
        let err = create_acme(&admin).unwrap_err();
        let AdminError::CreateFailed { leftovers, .. } = &err else {
            panic!("{step}: {err:?}")
        };
        assert_eq!(leftovers.len(), 1, "{step}: {leftovers:?}");
        assert!(err.to_string().contains("tenant_acme (kept"), "{err}");
        assert!(admin.has_record("acme"), "{step}");
        assert_eq!(*admin.databases.lock().unwrap(), ["tenant_acme"], "{step}");
        let log = admin.log.lock().unwrap().clone();
        assert!(!log.iter().any(|l| l.starts_with("rollback")), "{log:?}");
    }
}

#[test]
fn a_database_this_call_did_not_make_is_never_dropped() {
    let admin = FakeAdmin::default();
    admin
        .databases
        .lock()
        .unwrap()
        .push("tenant_acme".to_owned());
    let err = create_acme(&admin).unwrap_err();
    assert!(matches!(
        err,
        AdminError::CreateFailed {
            step: CreateStep::CreateDatabase,
            ..
        }
    ));
    assert!(
        admin
            .databases
            .lock()
            .unwrap()
            .contains(&"tenant_acme".to_owned())
    );
    assert!(!admin.has_record("acme"), "the row it reserved is released");
    assert!(
        !admin
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.starts_with("rollback-drop-db"))
    );
}

#[test]
fn a_failing_rollback_names_what_is_left_and_keeps_the_row_reachable() {
    let admin = FakeAdmin::default()
        .failing_at("migrate")
        .failing_at("drop_database");
    let err = create_acme(&admin).unwrap_err();
    let AdminError::CreateFailed { leftovers, .. } = &err else {
        panic!("{err:?}")
    };
    assert_eq!(leftovers.len(), 2, "{leftovers:?}");
    assert!(err.to_string().contains("database tenant_acme"));
    assert!(
        admin.has_record("acme"),
        "the row stays so tenant:drop can reach it"
    );
    // Same command resumes the provisioning row: the database exists, so it is reused, not dropped.
    create_acme(&admin).unwrap();
    assert!(admin.provisioning_ids.lock().unwrap().is_empty());
    // A failure while resuming leaves the row and the database it did not make.
    let admin = FakeAdmin::default()
        .failing_at("migrate")
        .failing_at("drop_database");
    let _ = create_acme(&admin);
    let admin_fail = admin.failing_at("finish");
    assert!(create_acme(&admin_fail).is_err());
    assert!(admin_fail.has_record("acme"));
    assert!(
        admin_fail
            .databases
            .lock()
            .unwrap()
            .contains(&"tenant_acme".to_owned())
    );
    create_acme(&admin_fail).unwrap();
}

#[test]
fn a_finished_tenant_or_another_domain_is_not_resumed() {
    let admin = FakeAdmin::default()
        .failing_at("migrate")
        .failing_at("drop_database");
    let _ = create_acme(&admin);
    assert!(matches!(
        create(&admin, "acme", "other.example.com", "tenant_acme"),
        Err(AdminError::Exists(_))
    ));
}
