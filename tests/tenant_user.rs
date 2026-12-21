//! ISO-DBUSER-001 (ADR-0005): per-tenant MySQL users, through the public API.
//!
//! The tests here need no server: the opt-in default, the `localhost` host default, the name and
//! host allow lists, and that no tenant password reaches `Debug` or `Display`. The statements and
//! the rollback order are unit-tested in `src/mysql/user/tests.rs` and `src/mysql/sql.rs`.
//!
//! The live canary is in `tenant_user/live.rs` (helpers in `tenant_user/support.rs`), `#[ignore]`d:
//! it needs `TENANCY_PRO_TEST_MYSQL_URL` and runs with
//! `cargo test --features mysql --test tenant_user -- --ignored --test-threads=1`.

#![cfg(feature = "mysql")]

#[path = "tenant_user/live.rs"]
mod live;
#[path = "tenant_user/support.rs"]
mod support;

use laravel::time::ExactDuration;
use laravel_rust_tenancy_pro::mysql::{
    AccountError, DbHost, DbUser, DbUserSettings, MAX_USER_LEN, MysqlSettings, ProvisionedUser,
    ServerDefaults, tenant_user_name,
};
use laravel_rust_tenancy_pro::{
    ConnectionSettings, DatabaseName, Secret, Tenant, TenantDatabase, TenantId, TenantStatus,
};

const PASSWORD: &str = "tenant-a-generated-PW-0123456789";

fn settings() -> MysqlSettings {
    let server = ServerDefaults {
        host: "db.internal".into(),
        username: "app".into(),
        password: Secret::new("server-default-pw"),
    };
    let timeouts = ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    };
    MysqlSettings::new("mysql", "central_db", server, timeouts).unwrap()
}

#[test]
fn per_tenant_users_are_off_unless_turned_on() {
    assert!(!DbUserSettings::default().enabled);
    assert!(
        !settings().db_users.enabled,
        "MysqlSettings::new keeps them off"
    );
    let on = settings().with_db_users(DbUserSettings {
        enabled: true,
        ..Default::default()
    });
    assert!(on.db_users.enabled);
}

#[test]
fn the_account_host_defaults_to_localhost_and_any_host_must_be_configured() {
    assert_eq!(DbUserSettings::default().host.as_str(), "localhost");
    assert_eq!(settings().db_users.host.as_str(), "localhost");
    assert_eq!(DbHost::new("%").unwrap().as_str(), "%", "allowed when set");
}

#[test]
fn account_parts_that_could_break_out_of_quotes_are_refused() {
    for bad in ["x'@'%", "a b", "a;b", "a`b", "a\\b", "a\"b", "a\nb", ""] {
        assert_eq!(DbHost::new(bad), Err(AccountError::InvalidHost), "{bad:?}");
    }
    for bad in ["u'--", "u@x", "u b", "u`", ""] {
        assert_eq!(DbUser::new(bad), Err(AccountError::InvalidUser), "{bad:?}");
    }
    assert_eq!(
        DbUser::new("a".repeat(MAX_USER_LEN + 1)),
        Err(AccountError::InvalidUser)
    );
}

#[test]
fn user_names_are_deterministic_and_fit_mysql() {
    let db = DatabaseName::new("tp_dbuser_a").unwrap();
    assert_eq!(tenant_user_name(&db).as_str(), "u_tp_dbuser_a");
    let long = DatabaseName::new(format!("tenant_{}", "x".repeat(57))).unwrap();
    let name = tenant_user_name(&long);
    assert!(name.as_str().len() <= MAX_USER_LEN, "{}", name.as_str());
    assert_eq!(name, tenant_user_name(&long));
    assert!(DbUser::new(name.as_str()).is_ok());
}

/// Canary: the generated password never appears in `Debug` or `Display` of any value carrying it.
#[test]
fn tenant_user_passwords_never_appear_in_debug_or_display() {
    let made = ProvisionedUser {
        user: DbUser::new("u_tp_dbuser_a").unwrap(),
        host: DbHost::default(),
        password: Secret::new(PASSWORD),
    };
    let tenant = Tenant {
        id: TenantId::new("tpa").unwrap(),
        status: TenantStatus::Active,
        database: TenantDatabase::new(
            "db.internal",
            DatabaseName::new("tp_dbuser_a").unwrap(),
            "u_tp_dbuser_a",
            Secret::new(PASSWORD),
        ),
    };
    let on = settings().with_db_users(DbUserSettings {
        enabled: true,
        ..Default::default()
    });
    let shown = [
        format!("{made:?}"),
        format!("{made:#?}"),
        format!("{}", made.password),
        format!("{tenant:?}"),
        format!("{tenant:#?}"),
        format!("{:?}", tenant.database),
        format!("{}", tenant.database.password),
        format!("{on:?}"),
    ];
    for text in &shown {
        assert!(!text.contains(PASSWORD), "{text}");
    }
    assert!(!format!("{on:?}").contains("server-default-pw"));
    assert!(
        shown[0].contains("u_tp_dbuser_a"),
        "the user name is not secret"
    );
}
