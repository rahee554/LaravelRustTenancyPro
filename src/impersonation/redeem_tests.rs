//! Tests that a redeemed impersonation signs in only after the start record was written, and
//! fails closed when the audit sink errors or the mark-used race is lost.

use super::*;
use crate::impersonation::IssueRequest;
use crate::impersonation::authorization::approved;
use crate::tenant::Tenant;

fn tenant() -> Tenant {
    crate::pool::tests::tenant("acme")
}

fn stored() -> StoredToken {
    IssueRequest::new(approved(&tenant(), "42"), "web").row("a".repeat(24), "hash".into(), 1_000)
}

fn presented() -> String {
    format!("{}.{}", "a".repeat(24), "B".repeat(48))
}

fn on(tenant: &Tenant) -> RedeemRequest<'_> {
    RedeemRequest {
        on_central_domain: false,
        tenant: Some(tenant),
        tenant_identity: None,
        guard: "web",
        purpose: Purpose::Impersonation,
        now: 1_010,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct LogDown;

#[test]
fn a_redeem_signs_in_only_after_the_start_record_is_written() {
    let acme = tenant();
    let row = stored();
    let accepted = accept(&on(&acme), &presented(), Some(&row), true).expect("accepted");
    assert_eq!(accepted.selector(), "a".repeat(24));
    let mut lines = Vec::new();
    let sign_in = finalize_redeem(accepted, true, 1_010, &Redactor::default(), |line| {
        lines.push(line.to_owned());
        Ok::<(), LogDown>(())
    })
    .expect("signed in");
    assert_eq!(
        lines,
        ["INFO impersonation.started actor=support:7 user=42 at=1010 tenant=acme"]
    );
    assert_eq!(sign_in.user_id, "42");
    assert_eq!(sign_in.guard, "web");
    assert_eq!(sign_in.redirect_path, "/");
    assert_eq!(sign_in.started.actor, "support:7");
}

#[test]
fn a_redeem_fails_closed_when_the_audit_sink_errors() {
    let acme = tenant();
    let row = stored();
    let accepted = accept(&on(&acme), &presented(), Some(&row), true).expect("accepted");
    let result = finalize_redeem(accepted, true, 1_010, &Redactor::default(), |_| {
        Err(LogDown)
    });
    assert!(matches!(result, Err(FinalizeError::Audit(LogDown))));
    let error = result.expect_err("refused");
    assert_eq!(
        error.to_string(),
        "the impersonation start could not be audited; nobody is signed in"
    );
}

#[test]
fn a_lost_mark_used_race_is_refused_without_writing_a_record() {
    let acme = tenant();
    let row = stored();
    let accepted = accept(&on(&acme), &presented(), Some(&row), true).expect("accepted");
    let mut written = false;
    let result = finalize_redeem(accepted, false, 1_010, &Redactor::default(), |_| {
        written = true;
        Ok::<(), LogDown>(())
    });
    assert!(matches!(result, Err(FinalizeError::Refused(Refusal::Used))));
    assert!(!written);
}

#[test]
fn accept_refuses_as_the_decision_does_and_forces_the_impersonation_purpose() {
    let acme = tenant();
    let row = stored();
    assert!(matches!(
        accept(&on(&acme), &presented(), Some(&row), false),
        Err(Refusal::WrongSecret)
    ));
    let mut as_handoff = on(&acme);
    as_handoff.purpose = Purpose::Handoff;
    assert!(accept(&as_handoff, &presented(), Some(&row), true).is_ok());
    let mut handoff_row = stored();
    handoff_row.purpose = Purpose::Handoff.as_str().to_owned();
    assert!(matches!(
        accept(&on(&acme), &presented(), Some(&handoff_row), true),
        Err(Refusal::WrongPurpose)
    ));
}

#[test]
fn debug_of_a_sign_in_hides_the_user() {
    let acme = tenant();
    let row = stored();
    let accepted = accept(&on(&acme), &presented(), Some(&row), true).expect("accepted");
    let sign_in = finalize_redeem(accepted, true, 1, &Redactor::default(), |_| {
        Ok::<(), LogDown>(())
    })
    .expect("signed in");
    let debug = format!("{sign_in:?}");
    assert!(debug.contains("acme"), "{debug}");
    assert!(!debug.contains("\"42\""), "{debug}");
}
