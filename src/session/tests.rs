use super::*;

fn id(raw: &str) -> TenantId {
    TenantId::new(raw).unwrap()
}

fn settings(driver: SessionDriver) -> SessionSettings {
    SessionSettings {
        driver,
        connection: None,
        table: "sessions".to_owned(),
        domain: None,
    }
}

#[test]
fn only_the_creating_tenant_keeps_a_session() {
    assert_eq!(guard_action(Some("acme"), &id("acme")), GuardAction::Keep);
    // Another tenant's session, a session with no tenant (issued before the guard), and a
    // near-miss are all reset, never adopted.
    assert_eq!(
        guard_action(Some("globex"), &id("acme")),
        GuardAction::Reset
    );
    assert_eq!(guard_action(None, &id("acme")), GuardAction::Reset);
    assert_eq!(guard_action(Some(""), &id("acme")), GuardAction::Reset);
    assert_eq!(guard_action(Some("ACME"), &id("acme")), GuardAction::Reset);
    assert_eq!(guard_action(Some("acme "), &id("acme")), GuardAction::Reset);
}

#[test]
fn database_driver_without_fixed_connection_passes() {
    let findings = check(&settings(SessionDriver::Database), true);
    assert_eq!(findings, SessionFindings::default());
}

#[test]
fn strict_mode_refuses_cookie_and_shared_drivers() {
    for driver in [
        SessionDriver::Cookie,
        SessionDriver::File,
        SessionDriver::Redis,
        SessionDriver::Memory,
    ] {
        let findings = check(&settings(driver.clone()), true);
        assert_eq!(findings.errors.len(), 1, "{driver:?}");
        assert!(findings.errors[0].contains("SESSION_DRIVER"), "{driver:?}");
        assert!(findings.warnings.is_empty(), "{driver:?}");
    }
    assert!(check(&settings(SessionDriver::Cookie), true).errors[0].contains("cookie"));
}

#[test]
fn strict_mode_refuses_a_fixed_connection_and_a_cookie_domain() {
    let fixed = SessionSettings {
        connection: Some("central".to_owned()),
        ..settings(SessionDriver::Database)
    };
    let errors = check(&fixed, true).errors;
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("SESSION_CONNECTION"));
    // The configured value is not repeated in the message.
    assert!(!errors[0].contains("central"));

    let domain = SessionSettings {
        domain: Some(".example.com".to_owned()),
        ..settings(SessionDriver::Database)
    };
    let errors = check(&domain, true).errors;
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("SESSION_DOMAIN"));
    assert!(!errors[0].contains("example"));

    // Both problems at once are both reported.
    let both = SessionSettings {
        domain: Some(".example.com".to_owned()),
        ..settings(SessionDriver::Cookie)
    };
    assert_eq!(check(&both, true).errors.len(), 2);
}

#[test]
fn without_strict_mode_refusals_are_warnings() {
    let both = SessionSettings {
        domain: Some(".example.com".to_owned()),
        ..settings(SessionDriver::Cookie)
    };
    let findings = check(&both, false);
    assert!(findings.errors.is_empty());
    assert_eq!(findings.warnings.len(), 2);
}

#[test]
fn a_custom_driver_is_refused_in_strict_mode_and_a_warning_otherwise() {
    let custom = settings(SessionDriver::Custom("dynamodb".to_owned()));
    let strict = check(&custom, true);
    assert!(strict.warnings.is_empty());
    assert_eq!(strict.errors.len(), 1);
    assert!(strict.errors[0].contains("dynamodb"));

    let relaxed = check(&custom, false);
    assert!(relaxed.errors.is_empty());
    assert_eq!(relaxed.warnings, strict.errors);
}

#[test]
fn strict_mode_refuses_a_schema_qualified_session_table() {
    let qualified = SessionSettings {
        table: "central.sessions".to_owned(),
        ..settings(SessionDriver::Database)
    };
    let errors = check(&qualified, true).errors;
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("SESSION_TABLE"));
    assert!(!errors[0].contains("central"));
    assert_eq!(check(&qualified, false).warnings, errors);
}
