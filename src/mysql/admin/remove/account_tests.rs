//! Security review M2 through the statements `tenant:drop` sends: the row is checked, then
//! `drop_database_and_user` runs against a recorder in place of the admin connection. The account
//! dropped is exactly the stored `user@host`, never the configured host or any other, and a stored
//! host that is not valid stops the drop before any statement.

use std::cell::RefCell;

use super::*;
use crate::mysql::settings::{DbUserSettings, test_settings};
use crate::secret::Secret;

/// Records every admin statement. Only `execute` is reached by `tenant:drop`.
#[derive(Default)]
struct Recorder {
    drop_user_fails: bool,
    sent: RefCell<Vec<String>>,
}

impl AccountAdmin for Recorder {
    async fn is_mariadb(&self) -> BackendResult<bool> {
        unreachable!("tenant:drop never creates an account, so it never probes the server")
    }

    async fn user_exists(&self, _: &DbUser) -> BackendResult<bool> {
        unreachable!("tenant:drop never checks for an account")
    }

    async fn create_user(&self, _: String) -> BackendResult<Option<Secret>> {
        unreachable!("tenant:drop never creates an account")
    }

    async fn execute(&self, sql: String) -> BackendResult<()> {
        let fails = self.drop_user_fails && sql.starts_with("DROP USER");
        self.sent.borrow_mut().push(sql);
        if fails {
            return Err(BackendError::new("statement failed: 1396"));
        }
        Ok(())
    }
}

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

fn db() -> DatabaseName {
    DatabaseName::new("tenant_acme").unwrap()
}

/// An inactive, dedicated tenant on the admin server with the given stored account.
fn row(user: Option<&str>, user_host: Option<&str>) -> TenantRow {
    TenantRow {
        id: "acme".into(),
        database: Some("tenant_acme".into()),
        status: "inactive".into(),
        mode: Some("dedicated".into()),
        host: None,
        port: None,
        username: user.map(str::to_owned),
        password: Some("pw".into()),
        user_host: user_host.map(str::to_owned),
        engine: None,
    }
}

/// Settings whose configured account host (`%`) differs from the stored one, so a drop at the
/// configured host would show.
fn settings() -> MysqlSettings {
    test_settings().with_db_users(DbUserSettings {
        enabled: true,
        host: DbHost::new("%").unwrap(),
        max_user_connections: None,
    })
}

/// The post-lock half of `drop_tenant` with the real DDL function on a recorder.
fn drop_sent(row: &TenantRow, admin: &Recorder) -> BackendResult<()> {
    let server = ServerEndpoint::parse("db.internal").unwrap();
    block_on(check_and_drop(
        &settings(),
        row,
        &db(),
        &server,
        async |db, account| drop_database_and_user(admin, db, account).await,
    ))
}

const DROP_DB: &str = "DROP DATABASE IF EXISTS `tenant_acme`";

#[test]
fn drop_removes_exactly_the_stored_account_and_no_other_host() {
    let admin = Recorder::default();
    drop_sent(&row(Some("u_tenant_acme"), Some("10.0.%")), &admin).unwrap();
    let sent = admin.sent.into_inner();
    assert_eq!(
        sent,
        vec![DROP_DB, "DROP USER IF EXISTS 'u_tenant_acme'@'10.0.%'"]
    );
    let user_drops = sent.iter().filter(|s| s.starts_with("DROP USER")).count();
    assert_eq!(user_drops, 1, "one account, never a sweep over hosts");
    assert!(
        sent.iter()
            .all(|s| !s.contains("@'%'") && !s.contains("localhost")),
        "neither the configured host nor the default: {sent:?}"
    );
}

#[test]
fn a_tampered_stored_host_stops_the_drop_before_any_statement() {
    for host in ["x'@'%", "", "10.0.0.1' OR '1", "%`;DROP USER root", "a b"] {
        let admin = Recorder::default();
        let err = drop_sent(&row(Some("u_tenant_acme"), Some(host)), &admin)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("stored database user host is invalid"),
            "{host:?}: {err}"
        );
        assert!(
            admin.sent.borrow().is_empty(),
            "{host:?}: nothing sent, not even DROP DATABASE"
        );
    }
}

#[test]
fn an_account_without_a_stored_host_or_not_generated_is_never_dropped() {
    let cases = [
        // An operator-supplied user that happens to carry the generated name.
        row(Some("u_tenant_acme"), None),
        // An operator-supplied user with a host stored by hand.
        row(Some("ops_user"), Some("10.0.%")),
        row(None, Some("10.0.%")),
    ];
    for r in cases {
        let admin = Recorder::default();
        drop_sent(&r, &admin).unwrap();
        assert_eq!(admin.sent.into_inner(), vec![DROP_DB], "{:?}", r.username);
    }
}

#[test]
fn a_failed_user_drop_keeps_the_record_and_says_so() {
    let admin = Recorder {
        drop_user_fails: true,
        ..Recorder::default()
    };
    let err = drop_sent(&row(Some("u_tenant_acme"), Some("10.0.%")), &admin)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("the database was dropped but its user was not")
            && err.contains("record is kept"),
        "{err}"
    );
    assert_eq!(admin.sent.borrow().len(), 2);
}

/// A create that stopped before it made its database leaves a row that names somebody else's.
#[test]
fn a_tenant_that_made_no_database_is_dropped_without_a_statement() {
    let id = TenantId::new("acme").unwrap();
    let account = (
        tenant_user_name(&db()),
        DbHost::new("10.0.%").expect("a host"),
    );
    for (foreign, statements) in [(true, 0), (false, 2)] {
        let admin = Recorder::default();
        let name = db();
        let done = drop_what_it_made(&admin, &id, &name, Some(&account), foreign);
        block_on(done).unwrap();
        assert_eq!(admin.sent.borrow().len(), statements, "foreign: {foreign}");
    }
}
