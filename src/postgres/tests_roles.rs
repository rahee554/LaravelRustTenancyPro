//! Creating per-tenant roles against recorders in place of the two admin connections: the
//! statements sent, on which connection and in which order, the rollback after every failure past
//! `CREATE ROLE`, the refusals that send nothing, and that the password never reaches a statement,
//! an error or `Debug` output. No server is needed. The drop tests are in `tests_roles_drop.rs`
//! and share the recorder.

use std::cell::RefCell;

use super::role::{PgRoleSettings, ProvisionedRole};
use super::role_admin::RoleAdmin;
use super::role_provision::create_tenant_role;
use super::role_sql;
use super::*;
use crate::backend::{BackendError, BackendResult};
use crate::secret::Secret;

pub(super) const DB: &str = "tenant_a";
pub(super) const ROLE: &str = "tr_tenant_a";

/// A fake server. Every call is recorded in the shared log as `<label>: <statement>`.
pub(super) struct Recorder<'a> {
    label: &'static str,
    log: &'a RefCell<Vec<String>>,
    pub(super) database: &'static str,
    pub(super) exists: bool,
    create_fails: bool,
    /// A statement starting with this fails.
    pub(super) fail_on: Option<&'static str>,
    /// The privilege lookup (`<KIND> <object>`, as logged) that answers "held".
    pub(super) held: Option<&'static str>,
    /// Every statement containing `REVOKE ALL` fails (the undo's revokes).
    pub(super) fail_revokes: bool,
}

impl<'a> Recorder<'a> {
    pub(super) fn new(label: &'static str, log: &'a RefCell<Vec<String>>) -> Self {
        Self {
            label,
            log,
            database: DB,
            exists: false,
            create_fails: false,
            fail_on: None,
            held: None,
            fail_revokes: false,
        }
    }

    fn push(&self, entry: &str) {
        self.log
            .borrow_mut()
            .push(format!("{}: {entry}", self.label));
    }
}

impl RoleAdmin for Recorder<'_> {
    async fn role_exists(&self, role: &PgRole) -> BackendResult<bool> {
        self.push(&format!("EXISTS {}", role.as_str()));
        Ok(self.exists)
    }

    async fn current_database(&self) -> BackendResult<String> {
        self.push("CURRENT_DATABASE");
        Ok(self.database.to_owned())
    }

    async fn create_role(&self, statement: Secret) -> BackendResult<()> {
        self.push(statement.expose());
        if self.create_fails {
            return Err(BackendError::new("creating the tenant role failed: 42710"));
        }
        Ok(())
    }

    async fn execute(&self, sql: String) -> BackendResult<()> {
        self.push(&sql);
        if self.fail_revokes && sql.contains("REVOKE ALL") {
            return Err(BackendError::new("a tenant role revoke failed: 42501"));
        }
        if self.fail_on.is_some_and(|start| sql.starts_with(start)) {
            return Err(BackendError::new("a tenant role statement failed: 42501"));
        }
        Ok(())
    }

    async fn holds(&self, sql: &'static str, role: &PgRole, object: &str) -> BackendResult<bool> {
        let kind = match sql {
            role_sql::SCHEMA_CREATE_HELD => "SCHEMA_CREATE",
            role_sql::DATABASE_TEMPORARY_HELD => "DATABASE_TEMPORARY",
            role_sql::DATABASE_CREATE_HELD => "DATABASE_CREATE",
            _ => "UNKNOWN",
        };
        let lookup = format!("{kind} {object}");
        let entry = format!("HOLDS {} {lookup}", role.as_str());
        self.push(&entry);
        if self.fail_on.is_some_and(|start| entry.starts_with(start)) {
            return Err(BackendError::new(
                "reading the tenant role's privileges failed",
            ));
        }
        Ok(self.held.is_some_and(|held| held == lookup))
    }
}

pub(super) fn block_on<F: std::future::Future>(f: F) -> F::Output {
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

pub(super) fn create(server: &Recorder, tenant: &Recorder) -> BackendResult<ProvisionedRole> {
    block_on(create_tenant_role(
        server,
        tenant,
        DB,
        &PgRoleSettings::default(),
    ))
}

pub(super) const GRANTS: [&str; 6] = [
    "tenant: REVOKE CREATE ON SCHEMA \"public\" FROM PUBLIC",
    "tenant: GRANT USAGE ON SCHEMA \"public\" TO \"tr_tenant_a\"",
    "tenant: GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA \"public\" TO \"tr_tenant_a\"",
    "tenant: GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA \"public\" TO \"tr_tenant_a\"",
    "tenant: ALTER DEFAULT PRIVILEGES IN SCHEMA \"public\" GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO \"tr_tenant_a\"",
    "tenant: ALTER DEFAULT PRIVILEGES IN SCHEMA \"public\" GRANT USAGE, SELECT ON SEQUENCES TO \"tr_tenant_a\"",
];

/// The read-back after the grants, on the tenant connection, one privilege per lookup.
pub(super) const VERIFY: [&str; 3] = [
    "tenant: HOLDS tr_tenant_a SCHEMA_CREATE public",
    "tenant: HOLDS tr_tenant_a DATABASE_TEMPORARY tenant_a",
    "tenant: HOLDS tr_tenant_a DATABASE_CREATE tenant_a",
];

pub(super) const UNDO: [&str; 7] = [
    "tenant: ALTER DEFAULT PRIVILEGES IN SCHEMA \"public\" REVOKE ALL ON SEQUENCES FROM \"tr_tenant_a\"",
    "tenant: ALTER DEFAULT PRIVILEGES IN SCHEMA \"public\" REVOKE ALL ON TABLES FROM \"tr_tenant_a\"",
    "tenant: REVOKE ALL ON ALL SEQUENCES IN SCHEMA \"public\" FROM \"tr_tenant_a\"",
    "tenant: REVOKE ALL ON ALL TABLES IN SCHEMA \"public\" FROM \"tr_tenant_a\"",
    "tenant: REVOKE ALL ON SCHEMA \"public\" FROM \"tr_tenant_a\"",
    "server: REVOKE ALL ON DATABASE \"tenant_a\" FROM \"tr_tenant_a\"",
    "server: DROP ROLE IF EXISTS \"tr_tenant_a\"",
];

fn assert_no_secret(log: &[String], text: &str, password: &str) {
    assert!(!text.contains(password), "{text}");
    for entry in log {
        assert!(!entry.contains(password), "{entry}");
    }
}

#[test]
fn create_checks_creates_and_grants_in_order_without_the_password() {
    let log = RefCell::new(Vec::new());
    let (server, tenant) = (Recorder::new("server", &log), Recorder::new("tenant", &log));
    let made = create(&server, &tenant).unwrap();
    let log = log.into_inner();
    assert_eq!(made.role.as_str(), ROLE);
    assert_eq!(made.password.expose().len(), 40);
    assert_eq!(log[0], "tenant: CURRENT_DATABASE");
    assert_eq!(log[1], "server: EXISTS tr_tenant_a");
    assert!(
        log[2].starts_with(
            "server: CREATE ROLE \"tr_tenant_a\" WITH LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE \
             NOINHERIT NOREPLICATION NOBYPASSRLS PASSWORD 'SCRAM-SHA-256$4096:"
        ),
        "{}",
        log[2]
    );
    assert_eq!(
        log[3],
        "server: GRANT CONNECT ON DATABASE \"tenant_a\" TO \"tr_tenant_a\""
    );
    assert_eq!(log[4..10], GRANTS);
    assert_eq!(log[10..], VERIFY);
    assert_no_secret(&log, &format!("{made:?}"), made.password.expose());
    assert!(!log.iter().any(|s| s.contains("DROP")), "nothing undone");
}

#[test]
fn an_existing_role_is_refused_before_anything_is_made() {
    let log = RefCell::new(Vec::new());
    let mut server = Recorder::new("server", &log);
    server.exists = true;
    let tenant = Recorder::new("tenant", &log);
    let error = create(&server, &tenant).unwrap_err().to_string();
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(
        log.into_inner(),
        ["tenant: CURRENT_DATABASE", "server: EXISTS tr_tenant_a"],
        "no CREATE, no GRANT, and the existing role is never dropped"
    );
}

#[test]
fn a_tenant_connection_on_another_database_is_refused_before_anything_is_sent() {
    let log = RefCell::new(Vec::new());
    let server = Recorder::new("server", &log);
    let mut tenant = Recorder::new("tenant", &log);
    tenant.database = "tenant_b";
    let error = create(&server, &tenant).unwrap_err().to_string();
    assert!(error.contains("another database"), "{error}");
    assert_eq!(log.into_inner(), ["tenant: CURRENT_DATABASE"]);
}

#[test]
fn a_failed_create_role_makes_nothing_and_drops_nothing() {
    let log = RefCell::new(Vec::new());
    let mut server = Recorder::new("server", &log);
    server.create_fails = true;
    let tenant = Recorder::new("tenant", &log);
    assert!(create(&server, &tenant).is_err());
    let log = log.into_inner();
    assert_eq!(
        log.len(),
        3,
        "a role made concurrently by someone else is not dropped"
    );
    assert!(
        !log.iter()
            .any(|s| s.contains("DROP") || s.contains("REVOKE ALL"))
    );
}

#[test]
fn a_failed_connect_grant_revokes_and_drops_the_new_role() {
    let log = RefCell::new(Vec::new());
    let mut server = Recorder::new("server", &log);
    server.fail_on = Some("GRANT CONNECT");
    let tenant = Recorder::new("tenant", &log);
    let error = create(&server, &tenant).unwrap_err().to_string();
    assert!(error.contains("dropped again"), "{error}");
    let log = log.into_inner();
    assert_eq!(log[4..], UNDO, "no schema grant after the failure");
}

#[test]
fn a_failed_schema_grant_revokes_and_drops_the_new_role() {
    let log = RefCell::new(Vec::new());
    let server = Recorder::new("server", &log);
    let mut tenant = Recorder::new("tenant", &log);
    tenant.fail_on = Some("GRANT SELECT, INSERT");
    let error = create(&server, &tenant).unwrap_err().to_string();
    assert!(error.contains("schema privileges"), "{error}");
    assert!(error.contains("dropped again"), "{error}");
    let log = log.into_inner();
    assert_eq!(log[4..7], GRANTS[..3]);
    assert_eq!(log[7..], UNDO);
}

#[test]
fn a_failed_rollback_revoke_still_attempts_the_drop() {
    let log = RefCell::new(Vec::new());
    let mut server = Recorder::new("server", &log);
    server.fail_on = Some("GRANT CONNECT");
    let mut tenant = Recorder::new("tenant", &log);
    tenant.fail_on = Some("ALTER DEFAULT PRIVILEGES IN SCHEMA \"public\" REVOKE");
    let error = create(&server, &tenant).unwrap_err().to_string();
    assert!(
        error.contains("the role was dropped"),
        "the drop succeeded, so the error must not say the role was left behind: {error}"
    );
    assert!(!error.contains("left behind"), "{error}");
    let log = log.into_inner();
    assert_eq!(
        log.last().map(String::as_str),
        Some("server: DROP ROLE IF EXISTS \"tr_tenant_a\""),
        "every revoke is attempted and the drop is the last statement"
    );
}

#[test]
fn a_failed_schema_grant_and_failed_revokes_still_revoke_on_database_and_drop() {
    let log = RefCell::new(Vec::new());
    let server = Recorder::new("server", &log);
    let mut tenant = Recorder::new("tenant", &log);
    tenant.fail_on = Some("GRANT SELECT, INSERT");
    tenant.fail_revokes = true;
    let error = create(&server, &tenant).unwrap_err().to_string();
    assert!(error.contains("schema privileges"), "{error}");
    assert!(error.contains("the role was dropped"), "{error}");
    let log = log.into_inner();
    assert!(
        log.contains(
            &"server: REVOKE ALL ON DATABASE \"tenant_a\" FROM \"tr_tenant_a\"".to_owned()
        ),
        "{log:?}"
    );
    assert!(
        log.contains(&"server: DROP ROLE IF EXISTS \"tr_tenant_a\"".to_owned()),
        "{log:?}"
    );
    assert_eq!(
        log[7..],
        UNDO,
        "every undo statement runs in order even though each revoke failed; a stop at the first error fails here"
    );
}

#[test]
fn invalid_database_names_send_nothing() {
    for bad in ["a\"b", "postgres", "", "a b", &"a".repeat(64)] {
        let log = RefCell::new(Vec::new());
        let (server, tenant) = (Recorder::new("server", &log), Recorder::new("tenant", &log));
        let settings = PgRoleSettings::default();
        assert!(block_on(create_tenant_role(&server, &tenant, bad, &settings)).is_err());
        assert!(log.into_inner().is_empty(), "{bad:?}");
    }
}
