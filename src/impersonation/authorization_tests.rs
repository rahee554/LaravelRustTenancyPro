//! Tests that no impersonation request exists without the central-admin policy approving it.

use super::*;
use crate::impersonation::IssueRequest;

fn tenant() -> Tenant {
    crate::pool::tests::tenant("acme")
}

fn ask<'a>(tenant: &'a Tenant, actor: &'a str, user_id: &'a str) -> AuthorizationRequest<'a> {
    AuthorizationRequest {
        on_central_domain: true,
        actor,
        tenant,
        user_id,
    }
}

#[test]
fn issuing_is_refused_when_the_policy_says_no() {
    let acme = tenant();
    let refused = AdminAuthorization::central_admin(&ask(&acme, "support:7", "42"), |_| false);
    assert!(matches!(refused, Err(IssueError::NotAuthorized)));
}

#[test]
fn issuing_is_refused_off_a_central_domain_without_asking_the_policy() {
    let acme = tenant();
    let mut request = ask(&acme, "support:7", "42");
    request.on_central_domain = false;
    let mut asked = false;
    let refused = AdminAuthorization::central_admin(&request, |_| {
        asked = true;
        true
    });
    assert!(matches!(refused, Err(IssueError::NotCentralDomain)));
    assert!(!asked);
}

#[test]
fn an_empty_actor_or_user_is_refused_before_the_policy() {
    let acme = tenant();
    let no_actor = AdminAuthorization::central_admin(&ask(&acme, " ", "42"), |_| true);
    assert!(matches!(no_actor, Err(IssueError::EmptyStartedBy)));
    let no_user = AdminAuthorization::central_admin(&ask(&acme, "support:7", ""), |_| true);
    assert!(matches!(no_user, Err(IssueError::EmptyUserId)));
}

#[test]
fn the_policy_sees_the_actor_tenant_and_user() {
    let acme = tenant();
    let mut seen = None;
    let approved = AdminAuthorization::central_admin(&ask(&acme, "support:7", "42"), |check| {
        seen = Some((
            check.actor.to_owned(),
            check.tenant.id.as_str().to_owned(),
            check.user_id.to_owned(),
        ));
        true
    })
    .expect("approved");
    assert_eq!(
        seen,
        Some(("support:7".to_owned(), "acme".to_owned(), "42".to_owned()))
    );
    assert_eq!(approved.actor(), "support:7");
    assert_eq!(approved.tenant().as_str(), "acme");
}

#[test]
fn the_approved_actor_is_the_one_recorded_on_the_row() {
    let acme = tenant();
    let approved =
        AdminAuthorization::central_admin(&ask(&acme, "ops:1", "42"), |_| true).expect("approved");
    let row = IssueRequest::new(approved, "web").row("a".repeat(24), "h".to_owned(), 1);
    assert_eq!(row.started_by, "ops:1");
    assert_eq!(row.user_id, "42");
}

#[test]
fn debug_shows_only_the_tenant() {
    let debug = format!("{:?}", approved(&tenant(), "42"));
    assert!(debug.contains("acme"), "{debug}");
    assert!(!debug.contains("support:7"), "{debug}");
    assert!(!debug.contains("\"42\""), "{debug}");
}
