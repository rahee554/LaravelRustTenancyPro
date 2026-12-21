use super::*;
use crate::mysql::settings::{MysqlSettings, test_settings};

fn settings() -> MysqlSettings {
    test_settings()
}

fn row() -> TenantRow {
    TenantRow {
        id: "acme".into(),
        database: Some("tenant_acme".into()),
        status: "active".into(),
        mode: Some("dedicated".into()),
        host: None,
        port: None,
        username: None,
        password: None,
        user_host: None,
    }
}

#[test]
fn dedicated_row_uses_server_defaults() {
    let t = row().into_tenant(&settings()).unwrap();
    assert_eq!(t.id.as_str(), "acme");
    assert_eq!(t.database.host, "db.internal");
    assert_eq!(t.database.username, "app");
    assert_eq!(t.database.password.expose(), "server-default-pw");
    assert!(t.status.is_servable());
}

#[test]
fn row_overrides_host_port_and_credentials() {
    let mut r = row();
    r.host = Some("tenant-db".into());
    r.port = Some(3307);
    r.username = Some("u_tenant_acme".into());
    r.password = Some("row-pw".into());
    assert_eq!(r.server(&settings()).unwrap(), "tenant-db:3307");
    let db = r.into_tenant(&settings()).unwrap().database;
    assert_eq!(db.host, "tenant-db:3307");
    assert_eq!(db.endpoint(), Ok(("tenant-db", 3307)));
    assert_eq!(db.username, "u_tenant_acme");
    assert_eq!(db.password.expose(), "row-pw");
}

#[test]
fn a_port_alone_keeps_the_default_host() {
    let mut r = row();
    r.port = Some(3308);
    let db = r.database(&settings()).unwrap();
    assert_eq!(db.host, "db.internal:3308");
}

#[test]
fn bad_ports_are_refused() {
    for p in [0, -1, 65_536, 1_000_000] {
        let mut r = row();
        r.port = Some(p);
        assert_eq!(r.database(&settings()), Err(RowError::Host), "{p}");
        assert_eq!(r.server(&settings()), Err(RowError::Host), "{p}");
    }
}

#[test]
fn half_a_credential_pair_is_refused() {
    let mut r = row();
    r.username = Some("u".into());
    assert_eq!(r.database(&settings()), Err(RowError::Credentials));
    let mut r = row();
    r.password = Some("p".into());
    assert_eq!(r.database(&settings()), Err(RowError::Credentials));
    let mut r = row();
    r.username = Some("u".into());
    r.password = Some(String::new());
    assert_eq!(r.database(&settings()), Err(RowError::Credentials));
}

/// Security review L5: a row naming the central database is never a tenant database, in any case.
#[test]
fn a_row_naming_the_central_database_is_refused() {
    for name in ["central_db", "CENTRAL_DB", "Central_Db"] {
        let mut r = row();
        r.database = Some(name.into());
        assert_eq!(
            r.database(&settings()),
            Err(RowError::CentralDatabase),
            "{name}"
        );
        assert_eq!(
            r.clone().into_tenant(&settings()).unwrap_err(),
            RowError::CentralDatabase
        );
        assert!(r.placement(&settings()).is_err());
    }
    assert!(!RowError::CentralDatabase.to_string().contains("central_db"));
}

#[test]
fn mode_rules_follow_adr_0006() {
    let mut r = row();
    r.mode = None;
    assert_eq!(
        r.into_tenant(&settings()).unwrap_err(),
        RowError::Mode(DatabaseModeError::MissingMode)
    );
    let mut r = row();
    r.mode = Some("Dedicated".into());
    assert!(matches!(
        r.into_tenant(&settings()),
        Err(RowError::Mode(DatabaseModeError::UnknownMode(_)))
    ));
    let mut r = row();
    r.database = None;
    assert_eq!(
        r.into_tenant(&settings()).unwrap_err(),
        RowError::Mode(DatabaseModeError::MissingDedicatedDatabase)
    );
    let mut r = row();
    r.mode = Some("default".into());
    assert_eq!(
        r.into_tenant(&settings()).unwrap_err(),
        RowError::Mode(DatabaseModeError::ConflictingDatabase)
    );
    let mut r = row();
    r.mode = Some("default".into());
    r.database = None;
    assert_eq!(
        r.into_tenant(&settings()).unwrap_err(),
        RowError::DefaultModeNotServed
    );
}

#[test]
fn invalid_stored_values_are_refused_without_echoing_them() {
    let mut r = row();
    r.status = "gone".into();
    assert_eq!(
        r.clone().into_tenant(&settings()).unwrap_err(),
        RowError::Status
    );
    r.status = "active".into();
    r.database = Some("x; DROP DATABASE mysql".into());
    assert_eq!(
        r.clone().into_tenant(&settings()).unwrap_err(),
        RowError::Database
    );
    r.database = Some("mysql".into());
    assert_eq!(r.into_tenant(&settings()).unwrap_err(), RowError::Database);
    let mut r = row();
    r.id = "Bad Id".into();
    let err = r.into_tenant(&settings()).unwrap_err();
    assert_eq!(err, RowError::Id);
    assert!(!err.to_string().contains("Bad"));
}

#[test]
fn debug_never_prints_the_password() {
    let mut r = row();
    r.password = Some("row-pw-secret".into());
    assert!(!format!("{r:?}").contains("row-pw-secret"));
    let db = {
        r.username = Some("u".into());
        r.database(&settings()).unwrap()
    };
    assert!(!format!("{db:?}").contains("row-pw-secret"));
}
