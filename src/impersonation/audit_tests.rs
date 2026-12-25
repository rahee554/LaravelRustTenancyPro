//! Tests for the impersonation audit: one record per start and per stop, carrying the tenant id
//! and the actor, and never the token, its selector or the stored hash.

use super::*;
use crate::impersonation::IssueRequest;
use crate::impersonation::authorization::approved;
use crate::secret::Secret;

const SELECTOR: &str = "CanarySelector0000000001";
const VERIFIER: &str = "CanaryVerifier0123456789012345678901234567890123";
const HASH: &str = "$argon2id$v=19$canary-hash-value";

fn stored() -> StoredToken {
    IssueRequest::new(approved(&crate::pool::tests::tenant("acme"), "42"), "web").row(
        SELECTOR.to_owned(),
        HASH.to_owned(),
        1_000,
    )
}

type Never = std::convert::Infallible;

fn token() -> String {
    format!("{SELECTOR}.{VERIFIER}")
}

fn assert_no_token(line: &str) {
    for canary in [
        token().as_str(),
        SELECTOR,
        VERIFIER,
        HASH,
        "Canary",
        "canary",
    ] {
        assert!(!line.contains(canary), "{canary} leaked into {line}");
    }
}

#[test]
fn the_canary_has_the_token_shape() {
    assert_eq!(SELECTOR.len(), super::super::token::SELECTOR_LENGTH);
    assert_eq!(VERIFIER.len(), super::super::token::VERIFIER_LENGTH);
    assert!(super::super::token::parse(&token()).is_some());
}

#[test]
fn a_start_writes_one_record_with_the_tenant_and_the_actor() {
    let mut lines = Vec::new();
    let event = record_start(&stored(), 1_010, &Redactor::default(), |line| {
        lines.push(line.to_owned());
        Ok::<(), Never>(())
    })
    .expect("written");
    assert_eq!(
        lines,
        ["INFO impersonation.started actor=support:7 user=42 at=1010 tenant=acme"]
    );
    assert_eq!(event.kind, AuditKind::Started);
    assert_eq!(event.tenant, "acme");
    assert_eq!(event.actor, "support:7");
    assert_eq!(event.user_id, "42");
    assert_no_token(&lines[0]);
    assert_no_token(&format!("{event:?}"));
}

#[test]
fn a_stop_writes_one_record_with_the_tenant_and_the_actor() {
    let acme = crate::tenant::TenantId::new("acme").expect("valid id");
    let mut lines = Vec::new();
    let event = record_stop(
        &acme,
        "support:7",
        "42",
        1_200,
        &Redactor::default(),
        |line| lines.push(line.to_owned()),
    );
    assert_eq!(
        lines,
        ["INFO impersonation.stopped actor=support:7 user=42 at=1200 tenant=acme"]
    );
    assert_eq!(event.kind, AuditKind::Stopped);
    assert_no_token(&lines[0]);
}

#[test]
fn a_start_and_a_stop_write_exactly_two_records() {
    let acme = crate::tenant::TenantId::new("acme").expect("valid id");
    let mut lines: Vec<String> = Vec::new();
    let redactor = Redactor::new([Secret::new(token())]);
    record_start(&stored(), 1_010, &redactor, |line| {
        lines.push(line.into());
        Ok::<(), Never>(())
    })
    .expect("written");
    record_stop(&acme, "support:7", "42", 1_200, &redactor, |line| {
        lines.push(line.into());
    });
    assert_eq!(lines.len(), 2);
    for line in &lines {
        assert!(line.ends_with(" tenant=acme"), "{line}");
        assert!(line.contains(" actor=support:7 "), "{line}");
        assert_no_token(line);
    }
}

#[test]
fn an_actor_cannot_forge_the_tenant_field_or_a_second_line() {
    let acme = crate::tenant::TenantId::new("acme").expect("valid id");
    let mut lines = Vec::new();
    record_stop(
        &acme,
        "x tenant=globex\nINFO forged",
        "42",
        1,
        &Redactor::default(),
        |line| lines.push(line.to_owned()),
    );
    assert_eq!(lines.len(), 1);
    assert!(!lines[0].contains('\n'));
    assert!(!lines[0].contains(" tenant=globex"));
    assert!(lines[0].ends_with(" tenant=acme"));
}
