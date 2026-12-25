//! CMD-001: a failed `create_database` never drops a database (ADR-0008, rollback). The database
//! counts as made only once that step succeeds; the failure may be "it already exists" (MySQL
//! 1007) for a database someone else created after the existence check.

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

fn create_acme(admin: &FakeAdmin) -> Result<(), AdminError> {
    block_on(create_tenant(
        admin,
        "acme",
        "acme.example.com",
        "tenant_acme",
        None,
        Some("ops_user".to_owned()),
        Secret::new("hunter2-secret"),
    ))
    .map(|_| ())
}

/// The leftovers of a `create_database` failure, after checking nothing was dropped.
fn failed_create_leftovers(admin: &FakeAdmin) -> Vec<String> {
    let err = create_acme(admin).unwrap_err();
    let AdminError::CreateFailed {
        step: CreateStep::CreateDatabase,
        leftovers,
        ..
    } = err
    else {
        panic!("{err:?}")
    };
    let log = admin.log.lock().unwrap();
    assert!(
        !log.iter().any(|l| l.starts_with("rollback-drop-db")),
        "drop_database was called: {log:?}"
    );
    assert!(
        admin
            .databases
            .lock()
            .unwrap()
            .contains(&"tenant_acme".to_owned()),
        "the database is still there"
    );
    leftovers
}

/// The 1007 race: someone else creates `tenant_acme` between the existence check and the create.
/// Their database is not dropped; the row stays and both are reported.
#[test]
fn a_database_made_by_someone_else_during_create_is_never_dropped() {
    let admin = FakeAdmin::default().with_database_created_after_check("tenant_acme");
    let leftovers = failed_create_leftovers(&admin);
    assert_eq!(leftovers.len(), 2, "{leftovers:?}");
    assert!(
        leftovers[0].starts_with("database tenant_acme"),
        "{leftovers:?}"
    );
    assert_eq!(leftovers[1], "row for tenant acme (provisioning)");
    assert!(admin.has_record("acme"), "the row stays for tenant:drop");
    assert!(
        !admin
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|l| l == "create-db:tenant_acme"),
        "this call made nothing"
    );
    // A resume does not adopt it: its create did not make it.
    let err = create_acme(&admin).unwrap_err();
    assert!(err.to_string().contains("refusing to adopt it"), "{err}");
}

/// A create that fails after its side effect (for example recording the marker failed) is not
/// rolled back by a drop either: the caller cannot tell it from the race above.
#[test]
fn a_failure_at_the_create_database_step_never_calls_drop_database() {
    let admin = FakeAdmin::default().failing_at("create_database");
    let leftovers = failed_create_leftovers(&admin);
    assert_eq!(leftovers.len(), 2, "{leftovers:?}");
    assert!(admin.has_record("acme"));
    assert_eq!(
        *admin.log.lock().unwrap(),
        vec!["reserve:acme", "create-db:tenant_acme"]
    );
}
