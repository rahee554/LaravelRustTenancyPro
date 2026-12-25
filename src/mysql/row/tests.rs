use super::*;
use crate::database_mode::{DatabaseMode, DatabaseModePolicy, DefaultConnection};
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
        engine: None,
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

/// Every engine a row can name, with and without a server and a login of its own.
#[test]
fn a_row_keeps_its_engine_and_never_borrows_the_mysql_server_for_another() {
    use ConnectionEngine::{Postgres, Sqlite};

    let stored = std::iter::once(None).chain(ConnectionEngine::ALL.iter().copied().map(Some));
    for engine in stored {
        for host in [None, Some("own-db")] {
            for port in [None, Some(3306), Some(5432), Some(6000)] {
                for login in [None, Some("own")] {
                    let mut r = row();
                    r.engine = engine.map(|e| e.as_str().to_owned());
                    r.host = host.map(str::to_owned);
                    r.port = port;
                    r.username = login.map(str::to_owned);
                    r.password = login.map(|_| "own-pw".to_owned());
                    let read = r.database(&settings());
                    let what = format!("{engine:?} {host:?} {port:?} {login:?}");
                    match engine {
                        Some(Postgres) if host.is_none() => {
                            assert_eq!(read, Err(RowError::Host), "{what}");
                        }
                        Some(Postgres) if login.is_none() => {
                            assert_eq!(read, Err(RowError::Credentials), "{what}");
                        }
                        _ => {
                            let db = read.unwrap();
                            assert_eq!(db.engine, engine, "{what}");
                            if engine == Some(Sqlite) {
                                let login = (db.username.as_str(), db.password.expose());
                                assert_eq!((db.host.as_str(), login), ("", ("", "")));
                                continue;
                            }
                            let default = if engine == Some(Postgres) { 5432 } else { 3306 };
                            let port = port.map_or(default, |p| u16::try_from(p).unwrap());
                            let host = host.unwrap_or("db.internal");
                            assert_eq!(db.endpoint(), Ok((host, port)), "{what}");
                            assert_eq!(db.username, login.unwrap_or("app"), "{what}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn an_unknown_engine_is_refused_and_never_read_as_the_default() {
    for bad in ["", " ", "MySQL", "postgres", "sqlite ", "oracle", "default"] {
        let mut r = row();
        r.engine = Some(bad.into());
        assert_eq!(r.database(&settings()), Err(RowError::Engine), "{bad:?}");
        assert_eq!(r.server(&settings()), Err(RowError::Engine), "{bad:?}");
        assert!(r.placement(&settings()).is_err(), "{bad:?}");
        assert_eq!(
            r.into_tenant(&settings()).unwrap_err(),
            RowError::Engine,
            "{bad:?}"
        );
    }
    assert!(!RowError::Engine.to_string().contains("oracle"));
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

/// Default mode loads only when the operator enabled it, and then without any database. The rules of
/// ADR-0006 and the dedicated tenants stay as they are.
#[test]
fn an_enabled_default_mode_gives_a_shared_tenant() {
    let shared = DefaultConnection::new("tenants").unwrap();
    let on = settings().with_modes(
        DatabaseModePolicy::with_default(shared),
        DatabaseMode::Dedicated,
    );
    let mut r = row();
    r.mode = Some("default".into());
    r.database = None;
    let t = r.clone().into_tenant(&on).unwrap();
    assert_eq!(t.id.as_str(), "acme");
    assert!(t.is_shared() && t.status.is_servable());
    assert_eq!(DatabasePlacement::from(&t), DatabasePlacement::Default);
    // Commands that need a database of the tenant's own still refuse it.
    assert_eq!(r.database(&on), Err(RowError::DefaultModeNotServed));

    let t = row().into_tenant(&on).unwrap();
    assert_eq!(t.database.name.as_str(), "tenant_acme");
    assert!(!t.is_shared());
    // Never inferred: a lost column does not make a tenant shared, with the mode on or off.
    for (mode, database) in [
        (None, None),
        (None, Some("tenant_acme")),
        (Some("dedicated"), None),
        (Some("default"), Some("tenant_acme")),
        (Some("Default"), None),
    ] {
        let mut r = row();
        r.mode = mode.map(str::to_owned);
        r.database = database.map(str::to_owned);
        for settings in [&on, &settings()] {
            let refused = r.clone().into_tenant(settings).unwrap_err();
            assert!(matches!(refused, RowError::Mode(_)), "{mode:?} {refused:?}");
        }
    }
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
