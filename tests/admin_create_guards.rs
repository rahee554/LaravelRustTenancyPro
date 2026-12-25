//! Security review fixes in `tenant:create`, through the fake port: credentials come in pairs (M6),
//! central domains are refused (L9), and a resumed create adopts only its own database (L8).

mod admin_common;

use admin_common::*;
use laravel_rust_tenancy_pro::ops::admin::{AdminError, CreateStep, create_tenant};
use laravel_rust_tenancy_pro::secret::Secret;

fn block_on<F: std::future::Future>(f: F) -> F::Output {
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

fn create_with(
    admin: &FakeAdmin,
    domain: &str,
    username: Option<&str>,
    password: &str,
) -> Result<(), AdminError> {
    block_on(create_tenant(
        admin,
        "acme",
        domain,
        "tenant_acme",
        None,
        username.map(str::to_owned),
        Secret::new(password),
    ))
    .map(|_| ())
}

#[test]
fn a_user_and_its_password_come_together_or_not_at_all() {
    let admin = FakeAdmin::default();
    for (user, pw) in [(Some("ops"), ""), (None, "pw-only"), (Some(""), "pw-only")] {
        let err = create_with(&admin, "acme.example.com", user, pw).unwrap_err();
        assert!(matches!(err, AdminError::Credentials), "{user:?}: {err}");
        assert!(!err.to_string().contains("pw-only"));
    }
    assert_eq!(admin.writes(), 0, "every refusal is a no-op");
    // Neither: the default (or a generated limited) user. Allowed.
    create_with(&admin, "acme.example.com", None, "").unwrap();
    assert!(admin.has_record("acme"));
}

#[test]
fn a_central_domain_is_refused_before_any_write() {
    let admin = FakeAdmin::default().with_central_domain("admin.example.com");
    let err = create_with(&admin, "ADMIN.example.com", None, "").unwrap_err();
    assert!(matches!(err, AdminError::CentralDomain(_)), "{err}");
    assert!(err.to_string().contains("central domain"), "{err}");
    assert_eq!(admin.writes(), 0);
    create_with(&admin, "shop.example.com", None, "").unwrap();
}

/// A first run finds a foreign database and refuses, but its rollback cannot release the row.
/// The rerun resumes that row: it must not adopt, migrate or drop the foreign database.
#[test]
fn a_resumed_create_never_adopts_a_database_it_did_not_make() {
    let admin = FakeAdmin::default().failing_at("release");
    admin
        .databases
        .lock()
        .unwrap()
        .push("tenant_acme".to_owned());
    let first = create_with(&admin, "acme.example.com", None, "").unwrap_err();
    assert!(first.to_string().contains("already exists"), "{first}");
    assert!(admin.has_record("acme"), "the row could not be released");

    let err = create_with(&admin, "acme.example.com", None, "").unwrap_err();
    let AdminError::CreateFailed {
        step,
        cause,
        leftovers,
    } = &err
    else {
        panic!("{err:?}");
    };
    assert_eq!(*step, CreateStep::CreateDatabase);
    assert!(cause.contains("did not make it"), "{cause}");
    assert_eq!(
        leftovers,
        &vec!["row for tenant acme (provisioning)".to_owned()]
    );
    let log = admin.log.lock().unwrap().clone();
    assert!(!log.iter().any(|l| l.starts_with("migrate:")), "{log:?}");
    assert!(
        !log.iter().any(|l| l.starts_with("rollback-drop-db")),
        "{log:?}"
    );
    assert!(
        admin
            .databases
            .lock()
            .unwrap()
            .contains(&"tenant_acme".to_owned())
    );
    assert!(
        admin
            .provisioning_ids
            .lock()
            .unwrap()
            .contains(&"acme".to_owned())
    );
}

/// The first run's rollback dropped its own database but could not release the row; someone then
/// makes a database of the same name. The resume must not adopt it.
#[test]
fn a_database_remade_by_someone_else_after_rollback_is_not_adopted() {
    let admin = FakeAdmin::default()
        .failing_at("migrate")
        .failing_at("release");
    assert!(create_with(&admin, "acme.example.com", None, "").is_err());
    assert!(
        admin.owned.lock().unwrap().is_empty(),
        "the drop cleared the record"
    );
    admin
        .databases
        .lock()
        .unwrap()
        .push("tenant_acme".to_owned());
    let err = create_with(&admin, "acme.example.com", None, "").unwrap_err();
    assert!(err.to_string().contains("did not make it"), "{err}");
    assert!(
        admin
            .databases
            .lock()
            .unwrap()
            .contains(&"tenant_acme".to_owned())
    );
}

/// The database this tenant's own interrupted run made is still adopted on resume.
#[test]
fn a_resumed_create_adopts_the_database_its_own_run_made() {
    let admin = FakeAdmin::default()
        .failing_at("migrate")
        .failing_at("drop_database");
    assert!(create_with(&admin, "acme.example.com", None, "").is_err());
    assert_eq!(
        *admin.owned.lock().unwrap(),
        vec!["acme:tenant_acme".to_owned()]
    );
    create_with(&admin, "acme.example.com", None, "").unwrap();
    assert!(admin.provisioning_ids.lock().unwrap().is_empty());
    let log = admin.log.lock().unwrap().clone();
    assert_eq!(
        log.iter().filter(|l| l.starts_with("create-db:")).count(),
        1,
        "{log:?}"
    );
}
