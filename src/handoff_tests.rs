//! Tests for the login handoff checks: replay, another tenant's host, the central domain, and
//! the purpose split from impersonation.

use super::*;
use crate::impersonation::Purpose;
use crate::impersonation::approved;
use crate::tenant::Tenant;

fn tenant(id: &str) -> Tenant {
    crate::pool::tests::tenant(id)
}

fn ask<'a>(tenant: &'a Tenant, user_id: &'a str) -> AuthorizationRequest<'a> {
    AuthorizationRequest {
        on_central_domain: true,
        actor: "",
        tenant,
        user_id,
    }
}

fn authorized(tenant: &Tenant, user_id: &str) -> HandoffAuthorization {
    HandoffAuthorization::signed_in_user(&ask(tenant, user_id), |_| true).expect("authorized")
}

fn issued(now: i64) -> StoredToken {
    request(authorized(&tenant("acme"), "42"), "web").row("a".repeat(24), "hash".to_owned(), now)
}

#[test]
fn a_handoff_is_refused_without_the_applications_approval() {
    let acme = tenant("acme");
    let refused = HandoffAuthorization::signed_in_user(&ask(&acme, "42"), |_| false);
    assert!(matches!(refused, Err(IssueError::NotAuthorized)));
    let mut off_central = ask(&acme, "42");
    off_central.on_central_domain = false;
    let refused = HandoffAuthorization::signed_in_user(&off_central, |_| true);
    assert!(matches!(refused, Err(IssueError::NotCentralDomain)));
    let refused = HandoffAuthorization::signed_in_user(&ask(&acme, " "), |_| true);
    assert!(matches!(refused, Err(IssueError::EmptyUserId)));
}

fn presented() -> String {
    format!("{}.{}", "a".repeat(24), "B".repeat(48))
}

fn on(tenant: &Tenant, now: i64) -> RedeemRequest<'_> {
    RedeemRequest {
        on_central_domain: false,
        tenant: Some(tenant),
        tenant_identity: None,
        guard: "web",
        purpose: Purpose::Handoff,
        now,
    }
}

#[test]
fn a_handoff_request_records_the_handoff_starter_and_purpose() {
    let issue = request(authorized(&tenant("acme"), "42"), "web");
    assert!(issue.validate().is_ok());
    let row = issue.row("a".repeat(24), "hash".to_owned(), 1_000);
    assert_eq!(row.purpose, "handoff");
    assert_eq!(row.started_by, STARTED_BY);
}

#[test]
fn a_fresh_handoff_token_signs_in_on_its_own_tenant_host() {
    let acme = tenant("acme");
    let row = issued(1_000);
    assert_eq!(
        redeem(&on(&acme, 1_010), &presented(), Some(&row), true),
        Ok(())
    );
}

#[test]
fn a_redeemed_handoff_token_cannot_be_replayed() {
    let acme = tenant("acme");
    let mut row = issued(1_000);
    row.consumed_at = Some(1_005);
    assert_eq!(
        redeem(&on(&acme, 1_010), &presented(), Some(&row), true),
        Err(Refusal::Used)
    );
}

#[test]
fn a_token_for_tenant_a_is_refused_on_tenant_b_host() {
    let globex = tenant("globex");
    let row = issued(1_000);
    assert_eq!(
        redeem(&on(&globex, 1_010), &presented(), Some(&row), true),
        Err(Refusal::WrongTenant)
    );
}

#[test]
fn an_expired_or_forged_handoff_token_is_refused() {
    let acme = tenant("acme");
    let row = issued(1_000);
    assert_eq!(
        redeem(&on(&acme, 9_999), &presented(), Some(&row), true),
        Err(Refusal::Expired)
    );
    assert_eq!(
        redeem(&on(&acme, 1_010), &presented(), Some(&row), false),
        Err(Refusal::WrongSecret)
    );
    assert_eq!(
        redeem(&on(&acme, 1_010), &presented(), None, true),
        Err(Refusal::UnknownToken)
    );
}

#[test]
fn a_handoff_never_signs_in_on_the_central_domain_or_without_a_tenant() {
    let acme = tenant("acme");
    let row = issued(1_000);
    let mut central = on(&acme, 1_010);
    central.on_central_domain = true;
    assert_eq!(
        redeem(&central, &presented(), Some(&row), true),
        Err(Refusal::CentralDomain)
    );
    let mut none = on(&acme, 1_010);
    none.tenant = None;
    assert_eq!(
        redeem(&none, &presented(), Some(&row), true),
        Err(Refusal::NoTenant)
    );
}

#[test]
fn an_impersonation_token_cannot_be_redeemed_as_a_handoff() {
    let acme = tenant("acme");
    let row = IssueRequest::new(approved(&tenant("acme"), "42"), "web").row(
        "a".repeat(24),
        "hash".to_owned(),
        1_000,
    );
    assert_eq!(
        redeem(&on(&acme, 1_010), &presented(), Some(&row), true),
        Err(Refusal::WrongPurpose)
    );
}

#[test]
fn redeem_forces_the_handoff_purpose_whatever_the_caller_set() {
    let acme = tenant("acme");
    let row = issued(1_000);
    let mut asked_as_impersonation = on(&acme, 1_010);
    asked_as_impersonation.purpose = Purpose::Impersonation;
    assert_eq!(
        redeem(&asked_as_impersonation, &presented(), Some(&row), true),
        Ok(())
    );
}

#[test]
fn a_handoff_is_neither_issued_nor_redeemed_for_a_tenant_that_is_not_servable() {
    let mut suspended = tenant("acme");
    suspended.status = crate::tenant::TenantStatus::Suspended;
    assert_eq!(
        request(authorized(&suspended, "42"), "web").validate(),
        Err(crate::impersonation::IssueError::TenantNotServable)
    );
    let row = issued(1_000);
    assert_eq!(
        redeem(&on(&suspended, 1_010), &presented(), Some(&row), true),
        Err(Refusal::TenantNotServable)
    );
}
