//! The read-back after a create's grants (security verification D1, D2) and the refusal to combine
//! per-tenant roles with a shared connect role (D4).
//!
//! On PostgreSQL 14 and older a non-superuser admin's `REVOKE CREATE ON SCHEMA public FROM PUBLIC`
//! is a warning that revokes nothing, so the create must read the catalog back and fail closed.
//! The recorders of `tests_roles.rs` answer "held" for one lookup; no server is needed for those.

use std::cell::RefCell;
use std::time::Duration;

use laravel::Application;
use laravel::config::database::ConnectionConfig;

use super::role::PgRoleSettings;
use super::role_provision::create_tenant_role;
use super::role_sql;
use super::tests_roles::{GRANTS, Recorder, UNDO, VERIFY, block_on, create};
use super::*;

#[test]
fn a_schema_create_still_held_after_the_grants_undoes_the_role() {
    let log = RefCell::new(Vec::new());
    let server = Recorder::new("server", &log);
    let mut tenant = Recorder::new("tenant", &log);
    tenant.held = Some("SCHEMA_CREATE public");
    let error = create(&server, &tenant).unwrap_err().to_string();
    assert!(
        error.contains("still holds CREATE on its schema"),
        "{error}"
    );
    assert!(error.contains("dropped again"), "{error}");
    let log = log.into_inner();
    assert_eq!(log[4..10], GRANTS);
    assert_eq!(log[10..11], VERIFY[..1], "the first lookup answers held");
    assert_eq!(log[11..], UNDO);
}

#[test]
fn a_temporary_privilege_still_held_undoes_the_role() {
    let log = RefCell::new(Vec::new());
    let server = Recorder::new("server", &log);
    let mut tenant = Recorder::new("tenant", &log);
    tenant.held = Some("DATABASE_TEMPORARY tenant_a");
    let error = create(&server, &tenant).unwrap_err().to_string();
    assert!(
        error.contains("still holds TEMPORARY on its database"),
        "{error}"
    );
    let log = log.into_inner();
    assert_eq!(log[10..12], VERIFY[..2]);
    assert_eq!(log[12..], UNDO);
}

#[test]
fn a_failed_lookup_fails_closed_and_undoes_the_role() {
    let log = RefCell::new(Vec::new());
    let server = Recorder::new("server", &log);
    let mut tenant = Recorder::new("tenant", &log);
    tenant.fail_on = Some("HOLDS tr_tenant_a DATABASE_CREATE");
    let error = create(&server, &tenant).unwrap_err().to_string();
    assert!(
        error.contains("checking the tenant role's privileges"),
        "{error}"
    );
    assert!(error.contains("dropped again"), "{error}");
    assert_eq!(log.into_inner()[13..], UNDO);
}

/// D2: with another schema, `public` is closed and checked as well.
#[test]
fn another_schema_also_closes_and_checks_public() {
    let role = PgRole::new("tr_tenant_a").unwrap();
    let grants = role_sql::schema_grants("app", &role).unwrap();
    assert_eq!(grants[0], "REVOKE CREATE ON SCHEMA \"app\" FROM PUBLIC");
    assert_eq!(grants[1], role_sql::REVOKE_PUBLIC_SCHEMA_CREATE);
    assert!(grants[1].contains("REVOKE CREATE ON SCHEMA public FROM PUBLIC"));
    assert_eq!(grants.len(), 7);
    assert_eq!(role_sql::schema_grants("public", &role).unwrap().len(), 6);
    let objects: Vec<_> = role_sql::forbidden("tenant_a", "app")
        .into_iter()
        .map(|c| (c.what, c.object))
        .collect();
    assert_eq!(
        objects,
        [
            ("CREATE on its schema", "app".to_owned()),
            ("CREATE on schema public", "public".to_owned()),
            ("TEMPORARY on its database", "tenant_a".to_owned()),
            ("CREATE on its database", "tenant_a".to_owned()),
        ]
    );

    let log = RefCell::new(Vec::new());
    let server = Recorder::new("server", &log);
    let mut tenant = Recorder::new("tenant", &log);
    tenant.held = Some("SCHEMA_CREATE public");
    let settings = PgRoleSettings::default().with_schema("app").unwrap();
    let made = block_on(create_tenant_role(&server, &tenant, "tenant_a", &settings));
    let error = made.unwrap_err().to_string();
    assert!(
        error.contains("still holds CREATE on schema public"),
        "{error}"
    );
    let log = log.into_inner();
    assert!(log.contains(&format!(
        "tenant: {}",
        role_sql::REVOKE_PUBLIC_SCHEMA_CREATE
    )));
    assert!(log.contains(&"tenant: HOLDS tr_tenant_a SCHEMA_CREATE app".to_owned()));
    assert_eq!(
        log.last().unwrap(),
        "server: DROP ROLE IF EXISTS \"tr_tenant_a\""
    );
}

#[test]
fn the_lookups_bind_role_and_object() {
    for sql in [
        role_sql::SCHEMA_CREATE_HELD,
        role_sql::DATABASE_TEMPORARY_HELD,
        role_sql::DATABASE_CREATE_HELD,
    ] {
        assert!(
            sql.contains("$1::text::name") && sql.contains("$2::text"),
            "{sql}"
        );
        assert_eq!(
            sql.matches('\'').count(),
            2,
            "one fixed privilege literal: {sql}"
        );
    }
}

/// A PostgreSQL connection where nothing listens: registering it opens nothing, so a refusal
/// decided before any statement needs no server.
fn app() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(|config, _| {
            let mut pg = ConnectionConfig::new("postgres://tp:tp@127.0.0.1:1/central");
            pg.acquire_timeout = Duration::from_millis(500).into();
            config.database.connections.insert("pg".into(), pg);
            config.database.default = "pg".into();
        })
        .create()
}

/// D4: a manager with a shared connect role refuses per-tenant roles before anything is sent; the
/// control (no connect role) gets past that check and fails only on the unreachable server.
#[laravel::test(app = app)]
async fn per_tenant_roles_refuse_a_shared_connect_role() {
    let admin = laravel::db::connection("pg").unwrap();
    let settings = PgRoleSettings::default();
    let shared = PostgresDatabaseManager::new(admin.clone(), "tenant_")
        .unwrap()
        .with_connect_role("app_login")
        .unwrap();
    let error = shared
        .create_tenant_role("tenant_a", &admin, &settings)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("shared connect role"), "{error}");

    let plain = PostgresDatabaseManager::new(admin.clone(), "tenant_").unwrap();
    let error = plain
        .create_tenant_role("tenant_a", &admin, &settings)
        .await
        .unwrap_err()
        .to_string();
    assert!(!error.contains("shared connect role"), "{error}");
}
