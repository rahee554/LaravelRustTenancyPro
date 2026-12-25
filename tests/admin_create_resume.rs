//! A create that stopped goes on where it began: on the server its row names (security review of
//! the admin console, L1).

mod admin_common;

use admin_common::FakeAdmin;
use laravel_rust_tenancy_pro::ops::admin::{AdminError, create_tenant};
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

fn create_on(admin: &FakeAdmin, host: Option<&str>) -> Result<(), AdminError> {
    block_on(create_tenant(
        admin,
        "acme",
        "acme.example.com",
        "tenant_acme",
        host.map(str::to_owned),
        None,
        Secret::new(""),
    ))
    .map(|_| ())
}

/// A create that failed at its migrations and could not be undone, on `host`.
fn stopped(host: Option<&str>) -> FakeAdmin {
    let admin = FakeAdmin::default()
        .failing_at("migrate")
        .failing_at("drop_database");
    create_on(&admin, host).expect_err("it stops");
    assert!(!admin.provisioning_ids.lock().unwrap().is_empty());
    admin
}

#[test]
fn a_create_does_not_go_on_with_another_server_named() {
    let admin = stopped(Some("db-a.internal"));
    let before = admin.log.lock().unwrap().clone();
    for host in ["db-b.internal", "db-a.internal:3307", ""] {
        let error = create_on(&admin, Some(host)).expect_err("another server");
        assert!(matches!(error, AdminError::OtherServer(_)), "{error:?}");
        // The console shows a refusal's words, so they name no server.
        assert!(!error.to_string().contains("internal"), "{error}");
    }
    assert_eq!(*admin.log.lock().unwrap(), before, "nothing was done");
    assert!(!admin.provisioning_ids.lock().unwrap().is_empty());
}

#[test]
fn a_create_goes_on_with_its_own_server_or_none_named() {
    for host in [None, Some("db-a.internal"), Some("DB-A.internal:3306")] {
        let admin = stopped(Some("db-a.internal"));
        create_on(&admin, host).expect("it goes on");
        assert!(admin.provisioning_ids.lock().unwrap().is_empty());
    }
    // Begun without a server: the row names the default one of the application.
    let admin = stopped(None);
    let error = create_on(&admin, Some("db-b.internal")).expect_err("another server");
    assert!(matches!(error, AdminError::OtherServer(_)), "{error:?}");
}
