//! Unit tests for endpoints, identifiers, connection options and SQL text. No server is needed.

use laravel::config::database::{Source, SslMode};
use laravel::time::ExactDuration;

use super::manager::{check_target, create_failed};
use super::sql;
use super::*;
use crate::database::endpoint::split_endpoint;
use crate::identifiers::IdentifierError;
use crate::middleware::ConnectionSettings;
use crate::pool::tests::tenant;
use crate::tenant::DatabaseName;

const PASSWORD: &str = "pool-test-password";

fn settings() -> PostgresConnectionSettings {
    PostgresConnectionSettings::new(ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    })
}

#[test]
fn a_host_without_a_port_uses_the_postgres_default() {
    assert_eq!(split_pg_endpoint("db"), Ok(("db", 5432)));
    assert_eq!(split_pg_endpoint("[::1]"), Ok(("::1", 5432)));
    assert_eq!(split_pg_endpoint("::1"), Ok(("::1", 5432)));
}

#[test]
fn an_explicit_port_is_kept_even_when_it_is_the_mysql_default() {
    assert_eq!(split_pg_endpoint("db:6543"), Ok(("db", 6543)));
    assert_eq!(split_pg_endpoint("db:3306"), Ok(("db", 3306)));
    assert_eq!(split_pg_endpoint("[::1]:5433"), Ok(("::1", 5433)));
}

#[test]
fn the_postgres_and_mysql_parsers_refuse_the_same_input() {
    for raw in [
        "", ":5432", "db:", "db:0", "db:65536", "-h", "d b", "[::1", "[::1]x", "a:b:c", "db\n",
    ] {
        assert!(split_pg_endpoint(raw).is_err(), "{raw:?}");
        assert!(split_endpoint(raw).is_err(), "{raw:?}");
    }
    for raw in ["db", "db:1", "[::1]:2", "::1"] {
        let pg = split_pg_endpoint(raw).map(|(host, _)| host);
        assert_eq!(pg, split_endpoint(raw).map(|(host, _)| host), "{raw:?}");
    }
}

#[test]
fn identifiers_use_the_crate_allow_list_and_63_bytes() {
    let max = "a".repeat(63);
    assert_eq!(validate_pg_identifier(&max), Ok(max.as_str()));
    let long = "a".repeat(64);
    assert_eq!(
        validate_pg_identifier(&long),
        Err(PgIdentifierError::TooLong(64))
    );
    let longer = "a".repeat(65);
    assert_eq!(
        validate_pg_identifier(&longer),
        Err(PgIdentifierError::Invalid(IdentifierError::TooLong(65)))
    );
    for bad in [
        "",
        "tenant\"x",
        "t'1",
        "t;1",
        "t 1",
        "t$1",
        "t-1",
        "t.1",
        "t\n",
    ] {
        assert!(validate_pg_identifier(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn system_databases_are_refused_in_any_case() {
    for name in ["postgres", "POSTGRES", "Template0", "template1", "mysql"] {
        assert!(validate_pg_identifier(name).is_err(), "{name:?}");
    }
    assert!(validate_pg_identifier("postgres_1").is_ok());
    assert_eq!(
        quoted_pg_identifier("Tenant_1").as_deref(),
        Ok("\"Tenant_1\"")
    );
}

#[test]
fn roles_refuse_quotes_dollars_and_long_names() {
    for ok in ["app", "postgres.abc123", "tenant-role_1"] {
        assert_eq!(validate_pg_role(ok), Ok(ok));
    }
    for bad in [
        "",
        "a'b",
        "a$b",
        "$tenancy_grant$",
        "a b",
        "a\\b",
        "a\"b",
        "a\n",
    ] {
        assert_eq!(
            validate_pg_role(bad),
            Err(PgIdentifierError::InvalidRole),
            "{bad:?}"
        );
    }
    let long = "r".repeat(64);
    assert_eq!(validate_pg_role(&long), Err(PgIdentifierError::InvalidRole));
}

#[test]
fn identifier_errors_never_repeat_the_input() {
    let hostile = "evil\n[ERROR] forged\u{1b}[31m";
    for text in [
        validate_pg_identifier(hostile).unwrap_err(),
        validate_pg_role(hostile).unwrap_err(),
    ]
    .map(|e| format!("{e} {e:?}"))
    {
        assert!(!text.contains("forged") && !text.contains('\n'), "{text}");
    }
}

/// Acceptance: the `Debug` output of a PostgreSQL tenant connection never holds the password,
/// while the typed options prove the password really reached the driver.
#[test]
fn connection_config_is_typed_and_its_debug_never_holds_the_password() {
    let mut t = tenant("acme");
    t.database.host = "pg.internal:6543".into();
    let config = settings().connection_config(&t, 4).unwrap();
    assert_eq!(config.max_connections, 4);
    let Source::Postgres(options) = &config.source else {
        panic!("expected typed PostgreSQL options");
    };
    assert_eq!(options.host, "pg.internal");
    assert_eq!(options.port, 6543);
    assert_eq!(options.username, "app");
    assert_eq!(options.database.as_deref(), Some("tenant_acme"));
    assert_eq!(options.password.as_deref(), Some(PASSWORD));
    assert_eq!(options.ssl_mode, SslMode::Require);
    let debug = format!(
        "{config:?} {config:#?} {options:?} {options:#?} {:?}",
        settings()
    );
    assert!(debug.contains("max_connections: 4"), "{debug}");
    assert!(!debug.contains(PASSWORD), "{debug}");
}

#[test]
fn the_default_port_and_tls_mode_are_applied() {
    let mut t = tenant("acme");
    t.database.host = "pg.internal".into();
    let config = settings()
        .with_ssl_mode(SslMode::VerifyFull)
        .connection_config(&t, 2)
        .unwrap();
    let Source::Postgres(options) = &config.source else {
        panic!("expected typed PostgreSQL options");
    };
    assert_eq!(options.port, 5432);
    assert_eq!(options.ssl_mode, SslMode::VerifyFull);
}

#[test]
fn invalid_settings_build_no_config_and_name_nothing() {
    let mut t = tenant("acme");
    t.database.host = "secret-host.internal:abc".into();
    let err = settings().connection_config(&t, 2).unwrap_err();
    assert_eq!(err, PgConfigError::Host);
    assert!(!format!("{err} {err:?}").contains("secret-host"));

    let mut t = tenant("acme");
    t.database.name = DatabaseName::new("a".repeat(64)).unwrap();
    assert_eq!(
        settings().connection_config(&t, 2).unwrap_err(),
        PgConfigError::Database
    );
    t.database.name = DatabaseName::new("postgres").unwrap();
    assert_eq!(
        settings().connection_config(&t, 2).unwrap_err(),
        PgConfigError::Database
    );

    let mut t = tenant("acme");
    t.database.username = String::new();
    assert_eq!(
        settings().connection_config(&t, 2).unwrap_err(),
        PgConfigError::Username
    );
}

#[test]
fn ddl_quotes_validated_names() {
    assert_eq!(
        sql::create_database("tenant_acme").unwrap(),
        "CREATE DATABASE \"tenant_acme\" TEMPLATE template0 ALLOW_CONNECTIONS false"
    );
    assert_eq!(
        sql::open_database("tenant_acme").unwrap(),
        "ALTER DATABASE \"tenant_acme\" WITH ALLOW_CONNECTIONS true CONNECTION LIMIT -1"
    );
    assert!(sql::open_database("postgres").is_err());
    assert_eq!(
        sql::drop_database("tenant_acme").unwrap(),
        "DROP DATABASE IF EXISTS \"tenant_acme\" WITH (FORCE)"
    );
    assert_eq!(
        sql::revoke_public("tenant_acme").unwrap(),
        "REVOKE CONNECT, TEMPORARY ON DATABASE \"tenant_acme\" FROM PUBLIC"
    );
    for bad in ["tenant\"; DROP DATABASE x; --", "postgres", "template1", ""] {
        assert!(sql::create_database(bad).is_err(), "{bad:?}");
        assert!(sql::drop_database(bad).is_err(), "{bad:?}");
        assert!(sql::revoke_public(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_grant_names_its_role_and_database_as_literals() {
    let sql = sql::grant_if_role_exists("tenant_acme", "postgres.abc").unwrap();
    assert!(
        sql.contains("pg_catalog.pg_roles WHERE rolname = 'postgres.abc'"),
        "{sql}"
    );
    assert!(sql.contains("EXECUTE pg_catalog.format('GRANT"), "{sql}");
    assert!(sql.contains("'tenant_acme', 'postgres.abc')"), "{sql}");
    assert!(
        sql.contains("GRANT CONNECT, TEMPORARY ON DATABASE %I TO %I"),
        "{sql}"
    );
    assert_eq!(sql.matches("$tenancy_grant$").count(), 2, "{sql}");
}

/// The reference stripped the dollar tag with one `replace` pass; a nested tag survived it.
#[test]
fn a_role_cannot_break_out_of_the_grant_block() {
    for role in [
        "postgres.abc'x",
        "x$tenancy_grant$",
        "$tenancy_$tenancy_grant$grant$",
        "a'); DROP DATABASE x; --",
    ] {
        assert!(
            sql::grant_if_role_exists("tenant_acme", role).is_err(),
            "{role:?}"
        );
    }
    assert!(sql::grant_if_role_exists("postgres", "app").is_err());
}

/// A replayed `CREATE DATABASE` reports "duplicate database" for the database its first run made,
/// so that error must say the database may be this call's and was not dropped.
#[test]
fn a_create_that_may_have_been_replayed_says_what_was_left() {
    let duplicate = create_failed(Some("42P04"), &"it already exists").to_string();
    assert!(duplicate.contains("left alone"), "{duplicate}");
    assert!(duplicate.contains("may have made it"), "{duplicate}");
    assert!(duplicate.ends_with("it already exists"), "{duplicate}");

    let unanswered = create_failed(None, &"connection reset").to_string();
    assert!(
        unanswered.contains("check whether the database exists"),
        "{unanswered}"
    );

    let refused = create_failed(Some("42501"), &"permission denied").to_string();
    assert_eq!(
        refused,
        "creating the tenant database failed: permission denied"
    );
}

#[test]
fn creates_and_drops_stay_under_the_prefix() {
    assert!(check_target("tenant_", "tenant_acme").is_ok());
    for bad in [
        "tenant_",
        "acme",
        "postgres",
        "tenant",
        "Tenant_acme",
        "tenant_\"x",
        "template1",
    ] {
        assert!(check_target("tenant_", bad).is_err(), "{bad:?}");
    }
    let err = check_target("tenant_", "central_db").unwrap_err();
    assert!(!err.to_string().contains("central_db"), "{err}");
}
