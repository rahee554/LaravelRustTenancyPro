//! Dropping per-tenant roles against the recorders of `tests_roles.rs`: only the stored role that
//! is the generated one is dropped, a tampered stored name is refused before any statement, a
//! retry is safe, and a failure names the role left behind. No server is needed.

use std::cell::RefCell;

use super::role::PgRoleSettings;
use super::role_provision::{drop_tenant_role, stored_generated_role};
use super::tests_roles::{DB, ROLE, Recorder, UNDO, block_on};
use crate::backend::BackendResult;

fn drop_role(server: &Recorder, tenant: Option<&Recorder>, stored: &str) -> BackendResult<()> {
    block_on(drop_tenant_role(
        server,
        tenant,
        DB,
        stored,
        &PgRoleSettings::default(),
    ))
}

#[test]
fn drop_removes_only_the_stored_generated_role() {
    let log = RefCell::new(Vec::new());
    let mut server = Recorder::new("server", &log);
    server.exists = true;
    let tenant = Recorder::new("tenant", &log);
    drop_role(&server, Some(&tenant), ROLE).unwrap();
    let mut expected = vec!["tenant: CURRENT_DATABASE", "server: EXISTS tr_tenant_a"];
    expected.extend(UNDO);
    assert_eq!(log.into_inner(), expected);
}

#[test]
fn drop_after_the_database_is_gone_only_drops_the_role() {
    let log = RefCell::new(Vec::new());
    let mut server = Recorder::new("server", &log);
    server.exists = true;
    drop_role(&server, None, ROLE).unwrap();
    assert_eq!(
        log.into_inner(),
        [
            "server: EXISTS tr_tenant_a",
            "server: DROP ROLE IF EXISTS \"tr_tenant_a\""
        ]
    );
}

#[test]
fn drop_of_a_role_already_gone_succeeds_and_sends_nothing_else() {
    let log = RefCell::new(Vec::new());
    let server = Recorder::new("server", &log);
    drop_role(&server, None, ROLE).unwrap();
    assert_eq!(log.into_inner(), ["server: EXISTS tr_tenant_a"]);
}

#[test]
fn a_tampered_stored_name_is_refused_before_any_statement() {
    for tampered in [
        "tr_tenant_b",
        "TR_tenant_a",
        "tr_tenant_a\"; DROP ROLE \"admin",
        "tr_tenant_a ",
        "postgres",
        "pg_signal_backend",
        "",
        "tenant_owner",
    ] {
        let log = RefCell::new(Vec::new());
        let mut server = Recorder::new("server", &log);
        server.exists = true;
        let tenant = Recorder::new("tenant", &log);
        let error = drop_role(&server, Some(&tenant), tampered).unwrap_err();
        assert!(error.to_string().starts_with("refusing"), "{tampered:?}");
        assert!(
            !error.to_string().contains(tampered) || tampered.is_empty(),
            "the message never repeats the stored text"
        );
        assert!(log.into_inner().is_empty(), "{tampered:?}");
    }
    assert!(stored_generated_role(DB, ROLE).is_ok());
}

#[test]
fn drop_through_a_connection_on_another_database_is_refused() {
    let log = RefCell::new(Vec::new());
    let mut server = Recorder::new("server", &log);
    server.exists = true;
    let mut tenant = Recorder::new("tenant", &log);
    tenant.database = "tenant_b";
    assert!(drop_role(&server, Some(&tenant), ROLE).is_err());
    assert_eq!(log.into_inner(), ["tenant: CURRENT_DATABASE"]);
}

#[test]
fn a_failed_drop_names_the_role_left_behind() {
    let log = RefCell::new(Vec::new());
    let mut server = Recorder::new("server", &log);
    server.exists = true;
    server.fail_on = Some("DROP ROLE");
    let error = drop_role(&server, None, ROLE).unwrap_err().to_string();
    assert!(
        error.contains("`tr_tenant_a`") && error.contains("left behind"),
        "{error}"
    );
}

#[test]
fn a_failed_drop_after_a_failed_revoke_names_both() {
    let log = RefCell::new(Vec::new());
    let mut server = Recorder::new("server", &log);
    server.exists = true;
    server.fail_on = Some("DROP ROLE");
    let mut tenant = Recorder::new("tenant", &log);
    tenant.fail_revokes = true;
    let error = drop_role(&server, Some(&tenant), ROLE)
        .unwrap_err()
        .to_string();
    assert!(error.contains("left behind"), "{error}");
    assert!(
        error.contains("the first privilege revoke also failed"),
        "{error}"
    );
}
