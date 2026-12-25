use std::sync::Arc;

use super::fake::{Fake, record};
use super::*;
use crate::tenant::TenantId;

#[test]
fn only_mysql_and_mariadb_are_registered_and_the_others_are_named() {
    assert_eq!(ServerEngine::parse("mysql"), Ok(ServerEngine::MySql));
    assert_eq!(ServerEngine::parse("mariadb"), Ok(ServerEngine::MariaDb));
    for (raw, named) in [("pgsql", "`pgsql`"), ("sqlite", "`sqlite`")] {
        let err = ServerEngine::parse(raw).unwrap_err().to_string();
        assert!(err.contains(named), "{err}");
    }
    assert!(ServerEngine::parse("MySQL").is_err());
}

#[test]
fn a_record_is_validated_and_its_address_has_one_spelling() {
    let ok = record("eu", "DB-EU:3306");
    assert_eq!(ok.address, "db-eu");
    assert_eq!(ok.fingerprint, None);
    assert!(!format!("{ok:?}").contains("admin-user-x"));
    let build = |name, address, var, ca| ServerRecord::new(name, "mysql", address, "u", var, ca);
    let var = "TENANCY_PRO_SERVER_A";
    for bad in [
        build("", "db", var, "ca"),
        build("-a", "db", var, "ca"),
        build("A", "db", var, "ca"),
        build("a", "db:0", var, "ca"),
        build("a", "u:p@db", var, "ca"),
        build("a", "db", "APP_KEY", "ca"),
        build("a", "db", "TENANCY_PRO_SERVER_", "ca"),
        build("a", "db", var, ""),
    ] {
        assert!(bad.is_err(), "{bad:?}");
    }
}

#[test]
fn an_edited_password_variable_is_never_read() {
    let mut edited = record("eu", "db-eu");
    edited.password_env = "PATH".into();
    assert!(matches!(edited.password(), Err(ServerError::NoPassword(_))));
}

/// Every combination of the stored fingerprint, what the server shows, and the confirmation.
#[laravel::test]
async fn trust_and_check_over_every_combination() {
    for stored in [None, Some("A"), Some("B")] {
        for seen in [None, Some("A")] {
            for confirm in [None, Some("eu"), Some("e")] {
                let case = format!("stored {stored:?}, seen {seen:?}, confirm {confirm:?}");
                let fake = Arc::new(Fake::default());
                let mut server = record("eu", "db-eu");
                server.fingerprint = stored.map(str::to_owned);
                fake.push(server);
                fake.see(seen);
                let registry = fake.registry();

                let checked = registry.check("eu").await;
                assert_eq!(
                    checked.is_ok(),
                    stored.is_some() && stored == seen,
                    "{case}"
                );
                let by_address = registry.usable("db-eu").await;
                assert_eq!(by_address.is_ok(), checked.is_ok(), "{case}");

                let trusted = registry.trust("eu", confirm).await;
                let replacing = stored.is_some() && stored != seen;
                let allowed = seen.is_some() && (!replacing || confirm == Some("eu"));
                assert_eq!(trusted.is_ok(), allowed, "{case}");
                let now = fake.records.lock().unwrap()[0].fingerprint.clone();
                let expected = if allowed { seen } else { stored };
                assert_eq!(now.as_deref(), expected, "{case}");
            }
        }
    }
}

#[laravel::test]
async fn a_server_with_tenants_is_not_removed() {
    let fake = Arc::new(Fake::default());
    let registry = fake.registry();
    registry.add(&record("eu", "db-eu")).await.unwrap();
    let again = registry.add(&record("eu2", "db-eu")).await;
    assert_eq!(again, Err(ServerError::Exists));
    let acme = TenantId::new("acme").unwrap();
    fake.tenants.lock().unwrap().push((acme, "db-eu".into()));

    assert!(registry.remove("eu", None).await.is_err());
    let err = registry.remove("eu", Some("eu")).await.unwrap_err();
    assert!(err.to_string().contains("acme"), "{err}");
    fake.tenants.lock().unwrap().clear();
    registry.remove("eu", Some("eu")).await.unwrap();
    assert!(registry.list().await.unwrap().is_empty());
    assert_eq!(registry.usable("db-eu").await, Ok(None));
}

/// Every field of a stored record, changed behind the registry's back: refused before the probe,
/// which here would answer with the trusted identity.
#[laravel::test]
async fn a_changed_record_is_refused_before_any_connection() {
    let edits: [fn(&mut ServerRecord); 7] = [
        |r| r.engine = ServerEngine::MySql,
        |r| r.address = "evil".into(),
        |r| r.username = "other".into(),
        |r| r.password_env = "TENANCY_PRO_SERVER_OTHER".into(),
        |r| r.ca_file = "other.crt".into(),
        |r| r.fingerprint = Some("B".into()),
        |r| r.seal = None,
    ];
    for (n, edit) in edits.iter().enumerate() {
        let fake = Arc::new(Fake::default());
        let mut server = record("eu", "db-eu");
        server.fingerprint = Some("A".into());
        fake.push(server);
        fake.see(Some("A"));
        let registry = fake.registry();
        assert!(registry.check("eu").await.is_ok());
        assert!(registry.pinned("db-eu").await.unwrap().is_some());
        edit(&mut fake.records.lock().unwrap()[0]);
        let refused = Err(ServerError::Tampered("eu".into()));
        assert_eq!(registry.check("eu").await, refused, "edit {n}");
        assert!(registry.trust("eu", Some("eu")).await.is_err(), "edit {n}");
        assert!(registry.pinned("db-eu").await.is_err(), "edit {n}");
    }
}

#[laravel::test]
async fn a_tenant_connection_is_pinned_only_to_a_trusted_server() {
    let fake = Arc::new(Fake::default());
    let registry = fake.registry();
    registry.add(&record("eu", "db-eu")).await.unwrap();
    assert_eq!(registry.pinned("db-other").await, Ok(None));
    assert_eq!(
        registry.pinned("db-eu").await,
        Err(ServerError::Untrusted("eu".into()))
    );
}
