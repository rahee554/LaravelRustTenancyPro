use std::sync::Arc;

use super::*;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantDatabase};

fn tenant(id: &str, status: TenantStatus) -> Tenant {
    Tenant {
        id: TenantId::new(id).expect("valid id"),
        status,
        database: TenantDatabase {
            host: "db.internal".to_owned(),
            name: DatabaseName::new(format!("tenant_{id}")).expect("valid name"),
            username: "u".to_owned(),
            password: Secret::new("p"),
            engine: None,
        },
    }
}

fn context(id: &str, status: TenantStatus) -> TenantContext {
    TenantContext::new(Arc::new(tenant(id, status)))
}

#[test]
fn an_active_tenant_gets_its_own_scope() {
    let scope = TenantScope::of(&context("acme", TenantStatus::Active)).unwrap();
    assert_eq!(scope.tenant_id().as_str(), "acme");
}

#[test]
fn a_missing_tenant_is_an_error_never_a_scope() {
    assert_eq!(TenantScope::require(None), Err(ScopeError::Missing));
}

#[test]
fn every_non_active_tenant_is_refused() {
    for status in [
        TenantStatus::Inactive,
        TenantStatus::Suspended,
        TenantStatus::Blocked,
    ] {
        let ctx = context("acme", status);
        for err in [
            TenantScope::of(&ctx).unwrap_err(),
            TenantScope::require(Some(&ctx)).unwrap_err(),
        ] {
            assert!(matches!(err, ScopeError::NotServable { status: s, .. } if s == status));
        }
    }
}

#[test]
fn scopes_of_different_tenants_differ() {
    let a = TenantScope::of(&context("a", TenantStatus::Active)).unwrap();
    let b = TenantScope::of(&context("b", TenantStatus::Active)).unwrap();
    assert_ne!(a, b);
    assert_eq!(a, scope_for_tests("a"));
}
