use super::*;
use crate::servers::fake::record;

#[test]
fn the_fingerprint_changes_with_every_pinned_part() {
    let server = record("eu", "db-eu");
    let base = fingerprint_of(&server, b"ca", "id");
    assert_eq!(base, fingerprint_of(&server, b"ca", "id"));
    assert!(base.starts_with("sha256:") && base.len() == 71, "{base}");
    let mut other_engine = server.clone();
    other_engine.engine = ServerEngine::MySql;
    for changed in [
        fingerprint_of(&server, b"ca2", "id"),
        fingerprint_of(&server, b"ca", "id2"),
        fingerprint_of(&record("eu", "db-eu:3307"), b"ca", "id"),
        fingerprint_of(&other_engine, b"ca", "id"),
    ] {
        assert_ne!(base, changed);
    }
}

/// Needs a server whose certificate is signed by the CA and names the host. Set
/// `TENANCY_PRO_TEST_SERVER_HOST`, `_USER`, `_CA`, `_ENGINE` and
/// `TENANCY_PRO_SERVER_TEST_PASSWORD`.
#[laravel::test]
#[ignore = "needs a live MySQL or MariaDB server with a verifiable TLS certificate"]
async fn a_live_server_gives_the_same_fingerprint_twice() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let server = ServerRecord::new(
        "live",
        &var("TENANCY_PRO_TEST_SERVER_ENGINE"),
        &var("TENANCY_PRO_TEST_SERVER_HOST"),
        &var("TENANCY_PRO_TEST_SERVER_USER"),
        "TENANCY_PRO_SERVER_TEST_PASSWORD",
        &var("TENANCY_PRO_TEST_SERVER_CA"),
    )
    .unwrap();
    let probe = MysqlServers {
        settings: crate::mysql::settings::test_settings(),
    };
    let first = probe.fingerprint(&server).await.unwrap();
    assert_eq!(first, probe.fingerprint(&server).await.unwrap());
}

#[test]
fn a_seal_needs_a_long_key_and_covers_every_field() {
    let key = Secret::new("k".repeat(32));
    let server = record("eu", "db-eu");
    assert_eq!(
        seal_with(&Secret::new("k".repeat(31)), &server),
        Err(ServerError::NoKey)
    );
    let base = seal_with(&key, &server).unwrap();
    assert_eq!(base.len(), 64);
    assert_ne!(
        seal_with(&Secret::new("j".repeat(32)), &server).unwrap(),
        base
    );
    let edits: [fn(&mut ServerRecord); 7] = [
        |r| r.name = "eu2".into(),
        |r| r.engine = ServerEngine::MySql,
        |r| r.address = "evil".into(),
        |r| r.username = "other".into(),
        |r| r.password_env = "TENANCY_PRO_SERVER_OTHER".into(),
        |r| r.ca_file = "other.crt".into(),
        |r| r.fingerprint = Some(String::new()),
    ];
    for (n, edit) in edits.iter().enumerate() {
        let mut changed = server.clone();
        edit(&mut changed);
        assert_ne!(seal_with(&key, &changed).unwrap(), base, "edit {n}");
    }
}
