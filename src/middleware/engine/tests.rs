//! One engine value builds the same `tenant:<id>` configuration for every caller, and only
//! recognises a registration that is the tenant's own connection on that engine.

use laravel::config::database::{Endpoint, MySqlOptions, Source, SslMode};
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
fn mysql_is_the_default_and_builds_a_mysql_source() {
    let engine = TenantEngine::default();
    assert_eq!(engine.kind(), ConnectionEngine::MySql);
    let config = engine
        .connection_config(&settings(), &tenant("eng-a"), 4)
        .unwrap();
    assert!(matches!(config.source, Source::MySql(_)));
    assert_eq!(config.max_connections, 4);
    assert!(engine.serves(&config, &tenant("eng-a")));
    // Another tenant's database is not this tenant's connection.
    assert!(!engine.serves(&config, &tenant("eng-b")));
    // A URL source is never taken for a tenant connection.
    assert!(!engine.serves(
        &ConnectionConfig::new("mysql://h/tenant_eng_a"),
        &tenant("eng-a")
    ));
}

#[test]
fn mariadb_is_an_engine_of_its_own_with_the_same_target() {
    let (engine, a) = (TenantEngine::MariaDb, tenant("eng-maria"));
    assert_eq!(engine.kind(), ConnectionEngine::MariaDb);
    let config = engine.connection_config(&settings(), &a, 4).unwrap();
    let mysql = TenantEngine::MySql
        .connection_config(&settings(), &a, 4)
        .unwrap();
    let (Source::MariaDb(have), Source::MySql(want)) = (&config.source, &mysql.source) else {
        panic!("one source per engine");
    };
    assert_eq!((&have.host, have.port), (&want.host, want.port));
    assert_eq!(have.database, want.database);
    assert!(engine.serves(&config, &a));
    assert!(!engine.serves(&config, &tenant("eng-b")));
    // The two write different SQL, so neither takes the other's open connection.
    assert!(!engine.serves(&mysql, &a) && !TenantEngine::MySql.serves(&config, &a));
    assert!(!engine.same_as(&TenantEngine::MySql));
}

/// Applies `change` to the MySQL options of `config`.
fn with_mysql(
    mut config: ConnectionConfig,
    change: impl FnOnce(&mut MySqlOptions),
) -> ConnectionConfig {
    if let Source::MySql(options) = &mut config.source {
        change(options);
    }
    config
}

#[test]
fn mysql_serves_only_the_exact_connection_it_builds() {
    let engine = TenantEngine::MySql;
    let a = tenant("eng-full");
    let exact = engine.connection_config(&settings(), &a, 4).unwrap();
    assert!(engine.serves(&exact, &a));
    // Pool size and timeouts do not change the target.
    assert!(engine.serves(&exact.clone().max_connections(9), &a));

    let other_tenant = engine
        .connection_config(&settings(), &tenant("eng-other"), 4)
        .unwrap();
    // Same source, but writes (or reads) go to another tenant's database.
    let mut redirected = exact.clone();
    redirected.write = Some(Endpoint::new("mysql://u:p@db.example.com/tenant_eng_other"));
    let mut reader = exact.clone();
    reader.read = Some(Endpoint::hosts(["replica.example.com"]));
    let rejected = [
        ("write endpoint", redirected),
        ("read endpoint", reader),
        ("init_sql", exact.clone().initialize("SET @x = 1")),
        (
            "host",
            with_mysql(exact.clone(), |o| o.host = "other.example.com".into()),
        ),
        ("port", with_mysql(exact.clone(), |o| o.port = 3307)),
        (
            "socket",
            with_mysql(exact.clone(), |o| o.socket = Some("/tmp/my.sock".into())),
        ),
        (
            "user",
            with_mysql(exact.clone(), |o| o.username = "root".into()),
        ),
        ("password", with_mysql(exact.clone(), |o| o.password = None)),
        ("database", with_mysql(exact.clone(), |o| o.database = None)),
        (
            "ssl_mode",
            with_mysql(exact.clone(), |o| o.ssl_mode = SslMode::Disable),
        ),
        (
            "ssl_root_cert",
            with_mysql(exact.clone(), |o| o.ssl_root_cert = Some("ca.pem".into())),
        ),
        (
            "ssl_client_cert",
            with_mysql(exact.clone(), |o| {
                o.ssl_client_cert = Some("client.pem".into());
            }),
        ),
        (
            "ssl_client_key",
            with_mysql(exact.clone(), |o| {
                o.ssl_client_key = Some("client.key".into());
            }),
        ),
        (
            "enable_cleartext_plugin",
            with_mysql(exact.clone(), |o| o.enable_cleartext_plugin = true),
        ),
        (
            "charset",
            with_mysql(exact.clone(), |o| o.charset = "latin1".into()),
        ),
        (
            "statement_cache_capacity",
            with_mysql(exact.clone(), |o| o.statement_cache_capacity += 1),
        ),
        ("time_precision", {
            let mut c = exact.clone();
            c.time_precision = 3;
            c
        }),
        ("sticky", {
            let mut c = exact.clone();
            c.sticky = !c.sticky;
            c
        }),
        ("max_lifetime", {
            let mut c = exact.clone();
            c.max_lifetime = Some(ExactDuration::from(std::time::Duration::from_secs(1)));
            c
        }),
        ("another tenant", other_tenant),
    ];
    for (what, config) in rejected {
        assert!(!engine.serves(&config, &a), "{what} must not be served");
    }
    let provider = exact
        .clone()
        .password_provider(|_| async { Ok(String::new()) });
    assert!(!engine.serves(&provider, &a), "password provider");
}

#[test]
fn a_malformed_host_is_the_fixed_error() {
    let mut bad = tenant("eng-host");
    bad.database.host = "db.example.com:notaport".into();
    let err = TenantEngine::MySql
        .connection_config(&settings(), &bad, 4)
        .unwrap_err();
    assert_eq!(err.to_string(), "tenant database settings are invalid");
}

#[cfg(feature = "sqlite")]
mod sqlite;
