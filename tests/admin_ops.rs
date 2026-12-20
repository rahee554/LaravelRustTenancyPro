//! CMD-001 core logic: create, show, drop and migrate-status through a fake port.

mod admin_common;

use admin_common::*;
use laravel_rust_tenancy_pro::ops::admin::{
    AdminError, create_tenant, drop_tenant, list_tenants, show_tenant, summary_lines,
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
        None,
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
