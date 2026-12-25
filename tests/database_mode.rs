//! Database mode (DBMODE-001, ADR-0006): default tenants use the default connection, dedicated
//! tenants use their own, and a missing dedicated database is an error, never a fallback.

use laravel_rust_tenancy_pro::{
    ConnectionTarget, DatabaseMode, DatabaseModeError, DatabaseModePolicy, DatabaseName,
    DatabasePlacement, DefaultConnection, Secret, Tenant, TenantDatabase, TenantId, TenantStatus,
    resolve_target,
};

fn id(raw: &str) -> TenantId {
    TenantId::new(raw).unwrap()
}

fn dedicated_db(name: &str) -> TenantDatabase {
    TenantDatabase {
        host: "10.0.0.5".into(),
        name: DatabaseName::new(name).unwrap(),
        username: "app".into(),
        password: Secret::new("pw-must-not-appear"),
        engine: None,
    }
}

fn mysql() -> DefaultConnection {
    DefaultConnection::new("mysql").unwrap()
}

#[test]
fn default_tenant_uses_the_default_connection_and_needs_row_scope() {
    let policy = DatabaseModePolicy::with_default(mysql());
    let placement = DatabasePlacement::from_parts(Some("default"), None).unwrap();
    let target = resolve_target(&policy, &id("acme"), &placement).unwrap();
    assert_eq!(target.connection_name(), "mysql");
    assert!(target.requires_row_scope());
    assert!(matches!(target, ConnectionTarget::Default { .. }));
    assert_eq!(placement.mode(), DatabaseMode::Default);
}

#[test]
fn dedicated_tenant_uses_its_own_connection_never_the_default() {
    let policy = DatabaseModePolicy::with_default(mysql());
    let placement =
        DatabasePlacement::from_parts(Some("dedicated"), Some(dedicated_db("tenant_acme")))
            .unwrap();
    let target = resolve_target(&policy, &id("acme"), &placement).unwrap();
    assert_eq!(target.connection_name(), "tenant:acme");
    assert_ne!(target.connection_name(), "mysql");
    assert!(!target.requires_row_scope());
    match target {
        ConnectionTarget::Dedicated { database, .. } => {
            assert_eq!(database.name.as_str(), "tenant_acme");
        }
        other => panic!("expected a dedicated target, got {other:?}"),
    }
    // The result does not depend on whether default mode is enabled.
    let strict = DatabaseModePolicy::dedicated_only();
    let again = resolve_target(&strict, &id("acme"), &placement).unwrap();
    assert_eq!(again.connection_name(), "tenant:acme");
}

#[test]
fn two_dedicated_tenants_get_two_connections() {
    let policy = DatabaseModePolicy::dedicated_only();
    let a = DatabasePlacement::Dedicated(dedicated_db("tenant_a"));
    let b = DatabasePlacement::Dedicated(dedicated_db("tenant_b"));
    let ta = resolve_target(&policy, &id("a"), &a).unwrap();
    let tb = resolve_target(&policy, &id("b"), &b).unwrap();
    assert_ne!(ta.connection_name(), tb.connection_name());
}

#[test]
fn missing_dedicated_database_is_an_error_not_a_fallback() {
    assert_eq!(
        DatabasePlacement::from_parts(Some("dedicated"), None),
        Err(DatabaseModeError::MissingDedicatedDatabase)
    );
}

#[test]
fn default_mode_is_refused_unless_the_operator_enabled_it() {
    let placement = DatabasePlacement::Default;
    let policy = DatabaseModePolicy::dedicated_only();
    assert_eq!(
        resolve_target(&policy, &id("acme"), &placement),
        Err(DatabaseModeError::DefaultModeRefused)
    );
}

#[test]
fn the_mode_is_never_inferred_or_guessed() {
    // No mode: refused, even when dedicated settings are present.
    assert_eq!(
        DatabasePlacement::from_parts(None, Some(dedicated_db("tenant_x"))),
        Err(DatabaseModeError::MissingMode)
    );
    assert_eq!(
        DatabasePlacement::from_parts(None, None),
        Err(DatabaseModeError::MissingMode)
    );
    for bad in [
        "",
        "Default",
        "DEDICATED",
        " default",
        "default\n",
        "shared",
    ] {
        assert!(
            matches!(
                DatabasePlacement::from_parts(Some(bad), None),
                Err(DatabaseModeError::UnknownMode(_))
            ),
            "{bad:?}"
        );
    }
    // Both given: ambiguous, refused.
    assert_eq!(
        DatabasePlacement::from_parts(Some("default"), Some(dedicated_db("tenant_x"))),
        Err(DatabaseModeError::ConflictingDatabase)
    );
}

#[test]
fn mode_text_round_trips() {
    for mode in [DatabaseMode::Default, DatabaseMode::Dedicated] {
        assert_eq!(mode.to_string().parse::<DatabaseMode>(), Ok(mode));
    }
}

#[test]
fn default_connection_names_cannot_collide_with_tenant_connections() {
    assert!(DefaultConnection::new("mysql").is_ok());
    assert!(DefaultConnection::new("central-db_2").is_ok());
    for bad in ["", "tenant:acme", "a b", "a;b", "x/y", "ten\u{e4}nt"] {
        assert_eq!(
            DefaultConnection::new(bad),
            Err(DatabaseModeError::InvalidConnectionName),
            "{bad:?}"
        );
    }
    assert!(DefaultConnection::new("a".repeat(64)).is_ok());
    assert!(DefaultConnection::new("a".repeat(65)).is_err());
}

#[test]
fn a_loaded_tenant_is_dedicated() {
    let tenant = Tenant {
        id: id("acme"),
        status: TenantStatus::Active,
        database: dedicated_db("tenant_acme"),
    };
    let placement = DatabasePlacement::from(&tenant);
    assert_eq!(placement.mode(), DatabaseMode::Dedicated);
    let policy = DatabaseModePolicy::dedicated_only();
    let target = resolve_target(&policy, &tenant.id, &placement).unwrap();
    assert_eq!(target.connection_name(), "tenant:acme");
}

#[test]
fn a_shared_tenant_is_in_default_mode_and_needs_the_policy() {
    let tenant = Tenant::shared(id("acme"), TenantStatus::Active);
    let placement = DatabasePlacement::from(&tenant);
    assert_eq!(placement, DatabasePlacement::Default);
    let off = DatabaseModePolicy::dedicated_only();
    assert_eq!(
        resolve_target(&off, &tenant.id, &placement).unwrap_err(),
        DatabaseModeError::DefaultModeRefused
    );
    let on = DatabaseModePolicy::with_default(DefaultConnection::new("tenants").unwrap());
    let target = resolve_target(&on, &tenant.id, &placement).unwrap();
    assert_eq!(target.connection_name(), "tenants");
}

#[test]
fn errors_and_targets_never_show_the_password_or_stored_values() {
    let placement = DatabasePlacement::Dedicated(dedicated_db("tenant_acme"));
    let policy = DatabaseModePolicy::dedicated_only();
    let target = resolve_target(&policy, &id("acme"), &placement).unwrap();
    for text in [
        format!("{placement:?}"),
        format!("{placement:#?}"),
        format!("{target:?}"),
        format!("{target:#?}"),
    ] {
        assert!(!text.contains("pw-must-not-appear"), "{text}");
    }
    let err = DatabasePlacement::from_parts(Some("evil\r\n[ERROR] forged"), None).unwrap_err();
    let shown = err.to_string();
    assert!(
        !shown.contains("evil") && !shown.contains('\n'),
        "{shown:?}"
    );
}
