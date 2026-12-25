use super::*;
#[cfg(feature = "postgres")]
use crate::ops::restore::PreRestoreBackup;

#[cfg(feature = "postgres")]
mod postgres;

#[test]
fn a_file_of_another_engine_is_refused_by_its_name() {
    let mysql = BackupEngine::MySql;
    assert!(mysql.check_file("a-1.sql").is_ok());
    for other in ["a-1.sqlite", "a-1.dump"] {
        let err = mysql.check_file(other).unwrap_err();
        assert!(
            matches!(err, BackupError::WrongEngine { .. }),
            "{other}: {err}"
        );
    }
    for unknown in ["a-1", "a-1.txt", "a-1.sql.partial", ""] {
        let err = mysql.check_file(unknown).unwrap_err();
        assert!(
            matches!(err, BackupError::UnsafePath(_)),
            "{unknown:?}: {err}"
        );
    }
}

#[cfg(feature = "sqlite")]
#[test]
fn a_mysql_dump_is_no_sqlite_backup() {
    let engine = BackupEngine::Sqlite(Arc::new(
        crate::sqlite::SqliteDirectory::new(&std::env::temp_dir()).unwrap(),
    ));
    assert!(engine.check_file("a-1.sqlite").is_ok());
    let err = engine.check_file("a-1.sql").unwrap_err().to_string();
    assert!(
        err.contains("sqlite") && err.contains("MySQL dump"),
        "{err}"
    );
}

#[test]
fn the_warnings_of_a_restore_fit_the_engine() {
    let report = RestoreReport {
        tenant: "a".to_owned(),
        database: "tenant_a".to_owned(),
        file: "a-1.sql".into(),
        forced: true,
        routines: true,
        pre_restore_backup: None,
        live: false,
    };
    assert_eq!(restore_lines(&report), report.lines());
    let copy = RestoreReport {
        file: "a-1.sqlite".into(),
        ..report.clone()
    };
    assert_ne!(restore_lines(&copy), copy.lines(), "no words about a dump");
}

#[test]
fn a_put_back_is_told_in_two_lines() {
    let mut report = PutBackReport {
        tenant: "a".to_owned(),
        database: "tenant_a".to_owned(),
        replaced: None,
        live: false,
    };
    assert_eq!(report.lines().len(), 1);
    report.replaced = Some("a-9.dump".into());
    assert!(report.lines()[1].ends_with("a-9.dump"));
}

/// Every backup engine of this build with every engine a tenant's record can name.
#[test]
fn a_backup_engine_refuses_a_tenant_stored_on_another_one() {
    #[allow(unused_mut)] // changed with the features on
    let mut engines = vec![(BackupEngine::MySql, &["mysql", "mariadb"][..])];
    #[cfg(feature = "sqlite")]
    engines.push((
        BackupEngine::Sqlite(Arc::new(
            crate::sqlite::SqliteDirectory::new(&std::env::temp_dir()).unwrap(),
        )),
        &["sqlite"][..],
    ));
    #[cfg(feature = "postgres")]
    engines.push((
        BackupEngine::Postgres(crate::postgres::PgBackup::new(
            crate::postgres::PostgresConnectionSettings::new(
                crate::middleware::ConnectionSettings::from_config(
                    &crate::config::TenancyConfig::default(),
                ),
            ),
        )),
        &["pgsql"][..],
    ));
    for (engine, own) in engines {
        let name = crate::DatabaseName::new("tenant_a").unwrap();
        let db = TenantDatabase::new("db", name, "u", crate::Secret::new("pw-secret"));
        assert!(engine.check_tenant(&db).is_ok(), "no engine stored");
        for stored in crate::ConnectionEngine::ALL {
            let answer = engine.check_tenant(&db.clone().on_engine(*stored));
            assert_eq!(answer.is_ok(), own.contains(&stored.as_str()), "{stored}");
            if let Err(err) = answer {
                let text = err.to_string();
                assert!(text.contains(&format!("`{stored}`")), "{text}");
                assert!(!text.contains("pw-secret"), "{text}");
            }
        }
    }
}
