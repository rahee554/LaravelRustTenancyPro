//! `create_limited_user` and `drop_user` against a recorder in place of the admin connection: the
//! statements sent, their order, the rollback on every failure after `CREATE USER`, and that the
//! generated password never reaches an error, a statement or `Debug` output.

use std::cell::RefCell;

use super::*;

const PASSWORD: &str = "Zq8#k!Lw2@vP9$mN4^rT";

/// What the fake server does. Every statement it receives is recorded.
#[derive(Default)]
struct Recorder {
    exists: bool,
    create_fails: bool,
    /// `None`: CREATE returns no password row. `Some(p)`: it returns `p`.
    password: Option<&'static str>,
    grant_fails: bool,
    drop_fails: bool,
    /// What the version probe reports: `true` for MariaDB.
    mariadb: bool,
    /// `true`: the version probe fails (the server cannot be asked). Nothing is decided then.
    probe_fails: bool,
    /// How many version probes ran (they are reads, so they are not in `sent`).
    probes: RefCell<u32>,
    sent: RefCell<Vec<String>>,
}

impl Recorder {
    fn ok() -> Self {
        Self {
            password: Some(PASSWORD),
            ..Self::default()
        }
    }

    fn sent(&self) -> Vec<String> {
        self.sent.borrow().clone()
    }
}

impl AccountAdmin for Recorder {
    async fn is_mariadb(&self) -> BackendResult<bool> {
        *self.probes.borrow_mut() += 1;
        if self.probe_fails {
            return Err(BackendError::new(
                "checking the database server version failed",
            ));
        }
        Ok(self.mariadb)
    }

    async fn user_exists(&self, user: &DbUser) -> BackendResult<bool> {
        self.sent
            .borrow_mut()
            .push(format!("EXISTS {}", user.as_str()));
        Ok(self.exists)
    }

    async fn create_user(&self, sql: String) -> BackendResult<Option<Secret>> {
        self.sent.borrow_mut().push(sql);
        if self.create_fails {
            return Err(BackendError::new(
                "creating the tenant database user failed: 1396",
            ));
        }
        Ok(self.password.map(Secret::new))
    }

    async fn execute(&self, sql: String) -> BackendResult<()> {
        let fails = (sql.starts_with("GRANT") && self.grant_fails)
            || (sql.starts_with("DROP USER") && self.drop_fails);
        self.sent.borrow_mut().push(sql);
        if fails {
            return Err(BackendError::new("statement failed: 1044 access denied"));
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
    DatabaseName::new("tenant_a").unwrap()
}

fn create(admin: &Recorder) -> BackendResult<ProvisionedUser> {
    block_on(create_limited_user(
        admin,
        &db(),
        &DbUserSettings::default(),
    ))
}

const CREATE: &str =
    "CREATE USER 'u_tenant_a'@'localhost' IDENTIFIED BY RANDOM PASSWORD PASSWORD EXPIRE NEVER";
const GRANT: &str = "GRANT ALL PRIVILEGES ON `tenant\\_a`.* TO 'u_tenant_a'@'localhost'";
const DROP: &str = "DROP USER IF EXISTS 'u_tenant_a'@'localhost'";

#[test]
fn success_checks_creates_then_grants_one_schema_on_localhost() {
    let admin = Recorder::ok();
    let made = create(&admin).unwrap();
    assert_eq!(admin.sent(), vec!["EXISTS u_tenant_a", CREATE, GRANT]);
    assert_eq!(made.user.as_str(), "u_tenant_a");
    assert_eq!(
        made.host.as_str(),
        "localhost",
        "owner decision: never % by default"
    );
    assert_eq!(made.password.expose(), PASSWORD);
    for line in admin.sent() {
        assert!(
            !line.contains(PASSWORD),
            "no statement carries the password"
        );
        assert!(!line.contains("GRANT OPTION") && !line.contains("*.*"));
    }
}

#[test]
fn provisioned_user_debug_never_shows_the_password() {
    let made = create(&Recorder::ok()).unwrap();
    let debug = format!("{made:?} {made:#?}");
    assert!(!debug.contains(PASSWORD), "{debug}");
    assert!(debug.contains("[redacted]"));
    assert_eq!(format!("{}", made.password), "[redacted]");
}

/// MariaDB has no `CREATE USER ... IDENTIFIED BY RANDOM PASSWORD`. The refusal comes before any
/// statement: only the version probe runs, and nothing is created, granted or dropped.
#[test]
fn mariadb_is_refused_and_nothing_is_sent() {
    let admin = Recorder {
        mariadb: true,
        ..Recorder::ok()
    };
    let err = create(&admin).unwrap_err().to_string();
    assert_eq!(err, MARIADB_REFUSAL);
    assert_eq!(err, "per-tenant DB users need MySQL 8.0.18+");
    assert_eq!(*admin.probes.borrow(), 1, "one version probe");
    assert!(
        admin.sent().is_empty(),
        "nothing sent after the probe: {:?}",
        admin.sent()
    );
}

/// Tenant create runs `refuse_mariadb` in `reserve`, before any write. On MariaDB it refuses with
/// the fixed text, and the gate sends no statement.
#[test]
fn tenant_create_refuses_mariadb_before_any_write() {
    let admin = Recorder {
        mariadb: true,
        ..Recorder::ok()
    };
    let err = block_on(refuse_mariadb(&admin)).unwrap_err().to_string();
    assert_eq!(err, "per-tenant DB users need MySQL 8.0.18+");
    assert_eq!(*admin.probes.borrow(), 1);
    assert!(admin.sent().is_empty(), "{:?}", admin.sent());
}

#[test]
fn the_gate_passes_mysql_and_sends_nothing() {
    let admin = Recorder::ok();
    block_on(refuse_mariadb(&admin)).unwrap();
    assert_eq!(*admin.probes.borrow(), 1);
    assert!(admin.sent().is_empty());
}

/// A probe that fails is an error, never a guess: no account is created and nothing is sent.
#[test]
fn a_failed_probe_refuses_and_sends_nothing() {
    let admin = Recorder {
        probe_fails: true,
        ..Recorder::ok()
    };
    assert!(create(&admin).is_err());
    assert!(admin.sent().is_empty(), "{:?}", admin.sent());
    assert!(block_on(refuse_mariadb(&admin)).is_err());
    assert!(admin.sent().is_empty());
}

#[test]
fn an_existing_account_is_refused_before_any_create() {
    let admin = Recorder {
        exists: true,
        ..Recorder::ok()
    };
    let err = create(&admin).unwrap_err().to_string();
    assert!(err.contains("already exists"), "{err}");
    assert_eq!(
        admin.sent(),
        vec!["EXISTS u_tenant_a"],
        "nothing was created or dropped"
    );
}

/// Security review M2: an orphan `u_<db>` at a host other than the configured one still blocks the
/// create. The server-side check matches the user name only, so an account at any host counts.
#[test]
fn an_account_at_another_host_than_the_configured_one_is_refused() {
    assert_eq!(
        USER_EXISTS_SQL,
        "SELECT 1 FROM mysql.user WHERE User = ? LIMIT 1"
    );
    assert!(
        !USER_EXISTS_SQL.contains("Host"),
        "never narrowed to one host"
    );
    // The recorder answers by name, as the query does; the configured host differs from the
    // default `localhost`. The live canary (`tests/tenant_user/live.rs`) covers a real orphan at
    // `localhost` with the configured host `%`.
    for configured in ["10.0.%", "%"] {
        let admin = Recorder {
            exists: true,
            ..Recorder::ok()
        };
        let settings = DbUserSettings {
            enabled: true,
            host: DbHost::new(configured).unwrap(),
            max_user_connections: None,
        };
        let err = block_on(create_limited_user(&admin, &db(), &settings))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("already exists on some host") && err.contains("`u_tenant_a`@host"),
            "{configured}: {err}"
        );
        assert_eq!(
            admin.sent(),
            vec!["EXISTS u_tenant_a"],
            "{configured}: nothing created, granted or dropped"
        );
    }
}

#[test]
fn a_failed_create_made_nothing_and_drops_nothing() {
    let admin = Recorder {
        create_fails: true,
        ..Recorder::ok()
    };
    assert!(create(&admin).is_err());
    assert_eq!(admin.sent(), vec!["EXISTS u_tenant_a", CREATE]);
}

#[test]
fn a_failed_grant_drops_the_new_account_again() {
    let admin = Recorder {
        grant_fails: true,
        ..Recorder::ok()
    };
    let err = create(&admin).unwrap_err().to_string();
    assert_eq!(admin.sent(), vec!["EXISTS u_tenant_a", CREATE, GRANT, DROP]);
    assert!(
        err.contains("granting") && err.contains("dropped again"),
        "{err}"
    );
    assert!(!err.contains(PASSWORD), "{err}");
}

#[test]
fn a_missing_password_drops_the_new_account_again() {
    let admin = Recorder::default();
    let err = create(&admin).unwrap_err().to_string();
    assert_eq!(admin.sent(), vec!["EXISTS u_tenant_a", CREATE, DROP]);
    assert!(err.contains("dropped again"), "{err}");
}

#[test]
fn a_short_generated_password_is_refused_and_the_account_dropped() {
    let admin = Recorder {
        password: Some("short-pw"),
        ..Recorder::default()
    };
    let err = create(&admin).unwrap_err().to_string();
    assert_eq!(admin.sent(), vec!["EXISTS u_tenant_a", CREATE, DROP]);
    assert!(err.contains("shorter than 20"), "{err}");
    assert!(!err.contains("short-pw"), "{err}");
}

#[test]
fn a_failed_rollback_names_the_account_left_behind() {
    let admin = Recorder {
        grant_fails: true,
        drop_fails: true,
        ..Recorder::ok()
    };
    let err = create(&admin).unwrap_err().to_string();
    assert!(
        err.contains("`u_tenant_a` was left behind") && err.contains("by hand"),
        "{err}"
    );
}

#[test]
fn the_configured_host_and_connection_cap_are_used() {
    let admin = Recorder::ok();
    let settings = DbUserSettings {
        enabled: true,
        host: DbHost::new("10.0.%").unwrap(),
        max_user_connections: Some(4),
    };
    let made = block_on(create_limited_user(&admin, &db(), &settings)).unwrap();
    assert_eq!(made.host.as_str(), "10.0.%");
    assert!(admin.sent()[1].ends_with("'u_tenant_a'@'10.0.%' IDENTIFIED BY RANDOM PASSWORD WITH MAX_USER_CONNECTIONS 4 PASSWORD EXPIRE NEVER"));
}

#[test]
fn drop_user_is_if_exists_on_the_given_account() {
    let admin = Recorder::ok();
    let user = DbUser::new("u_tenant_a").unwrap();
    block_on(drop_user(&admin, &user, &DbHost::default())).unwrap();
    assert_eq!(admin.sent(), vec![DROP]);
}
