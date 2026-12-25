use super::*;
use crate::domain::{CentralDomains, Domain};
use crate::middleware::ConnectionSettings;
use crate::postgres::PostgresConnectionSettings;
use crate::secret::Secret;
use crate::tenant::TenantId;

fn settings() -> PostgresAdminSettings {
    let timeouts = ConnectionSettings {
        acquire_timeout: Default::default(),
        idle_timeout: Default::default(),
    };
    PostgresAdminSettings::new(
        "central",
        "central_db",
        "admin",
        PostgresConnectionSettings::new(timeouts),
    )
    .with_central_domains(CentralDomains::parse(["admin.test"]).unwrap())
}

fn admin() -> server::Endpoint {
    server::Endpoint {
        host: "db.internal".into(),
        port: 5432,
    }
}

fn new_tenant(database: &str) -> NewTenant {
    NewTenant {
        id: TenantId::new("acme").unwrap(),
        domain: Domain::parse("acme.test").unwrap(),
        database: DatabaseName::new(database).unwrap(),
        host: None,
        username: None,
        password: Secret::new(""),
    }
}

fn check(new: &NewTenant) -> BackendResult<()> {
    check_request(&settings(), new, &admin())
}

#[test]
fn a_plain_request_is_accepted() {
    assert!(check(&new_tenant("tenant_acme")).is_ok());
    let mut new = new_tenant("tenant_acme");
    new.host = Some("DB.internal".into());
    assert!(check(&new).is_ok());
}

#[test]
fn hostile_and_foreign_names_are_refused() {
    let long = format!("tenant_{}", "a".repeat(57));
    for database in [
        "tenant_",
        "other_acme",
        "central_db",
        "postgres",
        "Tenant_x",
    ] {
        assert!(check(&new_tenant(database)).is_err(), "{database}");
    }
    if DatabaseName::new(long.as_str()).is_ok() {
        assert!(check(&new_tenant(&long)).is_err(), "64 bytes");
    }
}

#[test]
fn a_user_a_password_another_server_and_a_central_domain_are_refused() {
    let mut new = new_tenant("tenant_acme");
    new.username = Some("u".into());
    assert!(check(&new).is_err());
    let mut new = new_tenant("tenant_acme");
    new.password = Secret::new("hunter2");
    let error = check(&new).unwrap_err().to_string();
    assert!(!error.contains("hunter2"), "{error}");
    let mut new = new_tenant("tenant_acme");
    new.host = Some("elsewhere".into());
    assert!(check(&new).is_err());
    let mut new = new_tenant("tenant_acme");
    new.domain = Domain::parse("admin.test").unwrap();
    assert!(check(&new).is_err());
}
