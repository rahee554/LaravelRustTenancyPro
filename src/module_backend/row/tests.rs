use super::*;

fn central() -> Central {
    Central::new(Some("central".into()), Some("central_db".into()))
}

fn postgres_row() -> TenantRow {
    TenantRow {
        id: "acme".into(),
        database: Some("tenant_acme".into()),
        status: "active".into(),
        mode: Some("dedicated".into()),
        host: Some("db.internal:5432".into()),
        port: None,
        username: Some("tr_tenant_acme".into()),
        password: Some("hunter2".into()),
        engine: Some("pgsql".into()),
        provisioning: false,
    }
}

#[test]
fn the_stored_engine_wins_and_an_unknown_one_is_refused() {
    use ConnectionEngine::{MySql, Postgres, Sqlite};
    for default in [None, Some(MySql), Some(Sqlite), Some(Postgres)] {
        for other in [false, true] {
            assert_eq!(
                home_of(Some("pgsql"), default, true, other).unwrap(),
                Home::Postgres
            );
            assert_eq!(
                home_of(Some("sqlite"), default, false, other).unwrap(),
                Home::Sqlite
            );
            assert!(home_of(Some("PGSQL"), default, true, other).is_err());
        }
    }
    assert_eq!(
        home_of(None, Some(Sqlite), false, true).unwrap(),
        Home::Sqlite
    );
    assert_eq!(
        home_of(Some("mysql"), None, true, true).unwrap(),
        Home::Other
    );
    assert!(home_of(Some("mariadb"), Some(Postgres), true, false).is_err());
    assert!(home_of(None, None, true, false).is_err());
}

#[test]
fn without_a_postgresql_stack_its_tenants_are_not_served() {
    assert!(home_of(Some("pgsql"), None, false, false).is_err());
    assert!(home_of(None, Some(ConnectionEngine::Postgres), false, false).is_err());
    assert_eq!(
        home_of(Some("pgsql"), None, false, true).unwrap(),
        Home::Other
    );
}

#[test]
fn a_complete_row_loads_with_its_status() {
    let tenant = central().tenant(postgres_row(), Home::Postgres).unwrap();
    assert_eq!(tenant.database.host, "db.internal:5432");
    assert_eq!(tenant.status, TenantStatus::Active);
    let mut row = postgres_row();
    row.status = "suspended".into();
    let tenant = central().tenant(row, Home::Postgres).unwrap();
    assert_eq!(tenant.status, TenantStatus::Suspended);
}

#[test]
fn half_made_shared_and_central_rows_are_refused_without_the_password() {
    let breakers: [fn(&mut TenantRow); 7] = [
        |row| row.host = None,
        |row| row.username = None,
        |row| row.password = Some(String::new()),
        |row| row.database = None,
        |row| row.database = Some("central_db".into()),
        |row| row.status = "unknown".into(),
        |row| row.mode = Some("default".into()),
    ];
    for breaker in breakers {
        let mut row = postgres_row();
        breaker(&mut row);
        let error = central()
            .tenant(row, Home::Postgres)
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("tenant cannot be loaded: "), "{error}");
        assert!(!error.contains("hunter2"), "{error}");
    }
}

#[test]
fn a_sqlite_row_needs_no_server_and_no_login() {
    let mut row = postgres_row();
    row.engine = Some("sqlite".into());
    (row.host, row.username, row.password) = (None, None, None);
    let tenant = central().tenant(row, Home::Sqlite).unwrap();
    assert!(tenant.database.host.is_empty() && tenant.database.username.is_empty());
}
