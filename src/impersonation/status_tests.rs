//! Tests that a tenant which is not servable (inactive, suspended or blocked) gets no
//! impersonation token and redeems none, and that an active tenant does both. The rule is
//! `TenantStatus::is_servable`, the one `TenantScope::for_tenant` applies.

use super::authorization::approved;
use super::*;
use crate::tenant::Tenant;

const NOT_SERVABLE: [TenantStatus; 3] = [
    TenantStatus::Inactive,
    TenantStatus::Suspended,
    TenantStatus::Blocked,
];

fn tenant(status: TenantStatus) -> Tenant {
    let mut tenant = crate::pool::tests::tenant("acme");
    tenant.status = status;
    tenant
}

fn issue(tenant: &Tenant) -> IssueRequest {
    IssueRequest::new(approved(tenant, "42"), "web")
}

fn redeem_on(tenant: &Tenant) -> Result<(), Refusal> {
    let row = issue(&crate::pool::tests::tenant("acme")).row("a".repeat(24), "hash".into(), 1_000);
    let request = RedeemRequest {
        on_central_domain: false,
        tenant: Some(tenant),
        tenant_identity: None,
        guard: "web",
        purpose: Purpose::Impersonation,
        now: 1_010,
    };
    let presented = format!("{}.{}", "a".repeat(24), "B".repeat(48));
    decide(&request, &presented, Some(&row), true)
}

#[test]
fn the_rule_is_the_scope_rule() {
    for status in NOT_SERVABLE {
        assert!(!status.is_servable());
        assert!(crate::scope::TenantScope::for_tenant(&tenant(status)).is_err());
    }
    assert!(crate::scope::TenantScope::for_tenant(&tenant(TenantStatus::Active)).is_ok());
}

#[test]
fn no_token_is_issued_for_a_tenant_that_is_not_servable() {
    for status in NOT_SERVABLE {
        assert_eq!(
            issue(&tenant(status)).validate(),
            Err(IssueError::TenantNotServable),
            "{status:?}"
        );
    }
}

#[test]
fn an_active_tenant_gets_a_token() {
    assert_eq!(issue(&tenant(TenantStatus::Active)).validate(), Ok(()));
}

#[test]
fn a_tenant_that_is_not_servable_redeems_nothing() {
    for status in NOT_SERVABLE {
        assert_eq!(
            redeem_on(&tenant(status)),
            Err(Refusal::TenantNotServable),
            "{status:?}"
        );
    }
}

#[test]
fn an_active_tenant_redeems_a_valid_token() {
    assert_eq!(redeem_on(&tenant(TenantStatus::Active)), Ok(()));
}

#[test]
fn the_refusals_have_fixed_text() {
    assert_eq!(
        IssueError::TenantNotServable.to_string(),
        "the tenant is not active; no token is issued for it"
    );
    assert_eq!(
        Refusal::TenantNotServable.reason(),
        "the tenant is not active"
    );
}
