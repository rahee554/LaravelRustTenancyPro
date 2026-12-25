use laravel::config::database::Source;
use laravel::time::ExactDuration;

use super::*;
use crate::pool::tests::tenant;

fn settings() -> ConnectionSettings {
    ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    }
}

#[test]
fn connection_config_redacts_the_password() {
    let mut t = tenant("acme");
    t.database.host = "db.internal:3307".into();
    let config = settings().connection_config(&t, 3).unwrap();
    assert_eq!(config.max_connections, 3);
    // `Debug` redacts the whole source (host and database name too), so the tenant's data is
    // checked on the typed options, which prove the password really is in the config.
    let Source::MySql(options) = &config.source else {
        panic!("expected typed MySQL options");
    };
    assert_eq!(options.host, "db.internal");
    assert_eq!(options.port, 3307);
    assert_eq!(options.username, "app");
    assert_eq!(options.database.as_deref(), Some("tenant_acme"));
    assert_eq!(options.password.as_deref(), Some("pool-test-password"));
    let debug = format!("{config:?}");
    assert!(debug.contains("max_connections: 3"), "{debug}");
    assert!(!debug.contains("pool-test-password"), "{debug}");
}

#[test]
fn a_host_without_a_port_uses_the_mysql_default() {
    let mut t = tenant("acme");
    t.database.host = "db".into();
    let config = settings().connection_config(&t, 3).unwrap();
    let Source::MySql(options) = &config.source else {
        panic!("expected typed MySQL options");
    };
    assert_eq!(options.host, "db");
    assert_eq!(options.port, 3306);
}

#[test]
fn host_and_port_are_split() {
    assert_eq!(split_host_port("db"), Ok(("db", 3306)));
    assert_eq!(split_host_port("db:3307"), Ok(("db", 3307)));
    assert_eq!(split_host_port("[::1]:3307"), Ok(("::1", 3307)));
    assert_eq!(split_host_port("[::1]"), Ok(("::1", 3306)));
    assert_eq!(split_host_port("::1"), Ok(("::1", 3306)));
    assert_eq!(split_host_port("db:65535"), Ok(("db", 65535)));
}

/// L10: the connection and the backup tools use one parser, so they never disagree on a host.
#[test]
fn connection_and_endpoint_parsers_agree() {
    use crate::database::endpoint::split_endpoint;
    for raw in [
        "db",
        "db:3307",
        "[::1]",
        "[::1]:3310",
        "::1",
        "-h",
        "-h:3306",
        "db:0",
        "[db]:1",
        "",
    ] {
        assert_eq!(
            split_host_port(raw).ok(),
            split_endpoint(raw).ok(),
            "{raw:?}"
        );
    }
}

#[test]
fn an_ipv6_host_with_a_port_reaches_the_driver_unbracketed() {
    let mut t = tenant("acme");
    t.database.host = "[::1]:3310".into();
    let config = settings().connection_config(&t, 3).unwrap();
    let Source::MySql(options) = &config.source else {
        panic!("expected typed MySQL options");
    };
    assert_eq!(options.host, "::1");
    assert_eq!(options.port, 3310);
}

#[test]
fn malformed_hosts_are_rejected_not_defaulted() {
    for raw in [
        "[h]:abc",
        "[h]junk",
        "[h",
        "[h]:",
        "",
        ":3306",
        "db:",
        "db:0",
        "db:99999",
        "db: 3306",
        "db:+3306",
        "db:33 06",
        "d b",
        "db\n",
        "db\0:3306",
        "[]:3306",
        "[db.example]:3306",
        "[a[b]",
        "db:3307:",
        "db:abc:x",
        // Valid IPv6 inside the brackets, so each is rejected for its port or bracket tail.
        "[::1]:abc",
        "[::1]:0",
        "[::1]:99999",
        "[::1]junk",
        "[::1",
        "[::1]:3307:",
        // A leading `-` would read as an option to a command line tool (shared endpoint rule).
        "-h",
        "-h:3306",
    ] {
        assert_eq!(split_host_port(raw), Err(HostError), "{raw:?}");
    }
}

#[test]
fn an_invalid_host_builds_no_config_and_names_no_host() {
    let mut t = tenant("acme");
    t.database.host = "secret-host.internal:abc".into();
    let err = settings().connection_config(&t, 3).unwrap_err();
    assert_eq!(err.to_string(), "tenant database settings are invalid");
    assert!(!format!("{err:?} {err}").contains("secret-host"));
    t.database.host = "db".into();
    assert!(settings().connection_config(&t, 3).is_ok());
}

/// A registered server's requirement covers its host and port in any spelling, and nothing else.
#[test]
fn verified_tls_is_required_for_that_host_and_port_only() {
    require_verified_tls("Verified-Only.test", "ca.crt").unwrap();
    for (host, port, pinned) in [
        ("verified-only.test", 3306, true),
        ("VERIFIED-ONLY.TEST", 3306, true),
        ("verified-only.test", 3307, false),
        ("other.test", 3306, false),
    ] {
        assert_eq!(verified_ca(host, port).is_some(), pinned, "{host}:{port}");
    }
    assert!(require_verified_tls("u:p@host", "ca.crt").is_err());
}
