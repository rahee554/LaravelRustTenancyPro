// Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/impersonation.rs

//! Checking a presented token against its stored row, in a fixed order.

use std::fmt;

use super::errors::Refusal;
use super::{Purpose, token, valid_redirect};
use crate::tenant::Tenant;

/// A row of the central token table, as read back. `verifier_hash` is a password hash of the
/// secret half, never the secret itself. `Debug` omits it and the user ID.
#[derive(Clone)]
pub struct StoredToken {
    /// The token's lookup half.
    pub selector: String,
    /// A hash of the token's secret half.
    pub verifier_hash: String,
    /// The tenant the token signs in to.
    pub tenant_id: String,
    /// The tenant's database identity when the token was issued, if it tracks one.
    pub tenant_identity: Option<String>,
    /// The user to sign in, as the user type's ID displays.
    pub user_id: String,
    /// The session guard that signs the user in.
    pub guard: String,
    /// Where to send the browser afterwards: a path on the tenant's host.
    pub redirect_path: String,
    /// Who started the impersonation.
    pub started_by: String,
    /// The stored purpose text. See [`Purpose::as_str`].
    pub purpose: String,
    /// When the token stops working, in Unix seconds.
    pub expires_at: i64,
    /// When the token was redeemed, if it was, in Unix seconds.
    pub consumed_at: Option<i64>,
}

impl fmt::Debug for StoredToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredToken")
            .field("selector", &self.selector)
            .field("tenant_id", &self.tenant_id)
            .field("guard", &self.guard)
            .field("purpose", &self.purpose)
            .field("expires_at", &self.expires_at)
            .field("consumed_at", &self.consumed_at)
            .finish_non_exhaustive()
    }
}

/// What the request asks for, as the consume route sees it.
#[derive(Debug, Clone, Copy)]
pub struct RedeemRequest<'a> {
    /// Whether the request's host is a central domain.
    pub on_central_domain: bool,
    /// The tenant in scope for the request, if any: the resolved record, so its id and status
    /// come from one place (`TenantContext::tenant`).
    pub tenant: Option<&'a Tenant>,
    /// The tenant's current database identity, if it tracks one.
    pub tenant_identity: Option<&'a str>,
    /// The session guard the route signs in with.
    pub guard: &'a str,
    /// The purpose this route redeems.
    pub purpose: Purpose,
    /// The current time, in Unix seconds.
    pub now: i64,
}

/// Checks a presented token against the request, in a fixed order, and returns the first refusal.
/// Crate-internal: callers redeem through [`super::accept`] and [`super::finalize_redeem`]
/// (impersonation) or [`crate::handoff::redeem`] (handoff), which pin the purpose.
///
/// `found` is the row with the presented token's selector, if any. `secret_matches` is the
/// result of verifying the secret against `found`'s hash; the caller computes it, because
/// verification is asynchronous. Returns `Ok(())` only when the row may now be marked used.
///
/// # Errors
///
/// The first [`Refusal`] that applies, in this order: central domain, no tenant, tenant not
/// servable, malformed, unknown, wrong secret, wrong purpose, wrong tenant, wrong guard, wrong database, bad redirect,
/// used, expired.
pub(crate) fn decide(
    request: &RedeemRequest<'_>,
    presented: &str,
    found: Option<&StoredToken>,
    secret_matches: bool,
) -> Result<(), Refusal> {
    if request.on_central_domain {
        return Err(Refusal::CentralDomain);
    }
    let Some(tenant) = request.tenant else {
        return Err(Refusal::NoTenant);
    };
    // The same rule as `TenantScope::for_tenant`: only a servable tenant redeems anything.
    if !tenant.status.is_servable() {
        return Err(Refusal::TenantNotServable);
    }
    let Some((selector, _verifier)) = token::parse(presented) else {
        return Err(Refusal::Malformed);
    };
    let Some(stored) = found else {
        return Err(Refusal::UnknownToken);
    };
    if stored.selector != selector {
        return Err(Refusal::UnknownToken);
    }
    if !secret_matches {
        return Err(Refusal::WrongSecret);
    }
    if stored.purpose != request.purpose.as_str() {
        return Err(Refusal::WrongPurpose);
    }
    if stored.tenant_id != tenant.id.as_str() {
        return Err(Refusal::WrongTenant);
    }
    if stored.guard != request.guard {
        return Err(Refusal::WrongGuard);
    }
    if let Some(bound) = stored.tenant_identity.as_deref()
        && request.tenant_identity != Some(bound)
    {
        return Err(Refusal::WrongDatabase);
    }
    if !valid_redirect(&stored.redirect_path) {
        return Err(Refusal::BadRedirect);
    }
    if stored.consumed_at.is_some() {
        return Err(Refusal::Used);
    }
    if stored.expires_at <= request.now {
        return Err(Refusal::Expired);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::IssueRequest;
    use super::super::authorization::approved;
    use super::*;

    fn tenant() -> Tenant {
        crate::pool::tests::tenant("acme")
    }

    fn stored(now: i64) -> StoredToken {
        IssueRequest::new(approved(&tenant(), "42"), "web").row(
            "a".repeat(24),
            "hash".to_owned(),
            now,
        )
    }

    fn request(tenant: &Tenant, now: i64) -> RedeemRequest<'_> {
        RedeemRequest {
            on_central_domain: false,
            tenant: Some(tenant),
            tenant_identity: None,
            guard: "web",
            purpose: Purpose::Impersonation,
            now,
        }
    }

    fn presented() -> String {
        format!("{}.{}", "a".repeat(24), "B".repeat(48))
    }

    #[test]
    fn a_fresh_token_is_accepted_for_its_tenant() {
        let tenant = tenant();
        let row = stored(1_000);
        let token = presented();
        let req = request(&tenant, 1_010);
        assert_eq!(decide(&req, &token, Some(&row), true), Ok(()));
        assert_eq!(
            decide(&req, &token, Some(&row), false),
            Err(Refusal::WrongSecret)
        );
    }

    #[test]
    fn expiry_is_checked_from_the_issued_lifetime() {
        let tenant = tenant();
        let row = stored(1_000);
        assert_eq!(
            decide(&request(&tenant, 1_060), &presented(), Some(&row), true),
            Err(Refusal::Expired)
        );
    }

    #[test]
    fn a_token_is_accepted_up_to_the_last_second_before_expiry() {
        let tenant = tenant();
        let row = stored(1_000);
        assert_eq!(row.expires_at, 1_060);
        assert_eq!(
            decide(&request(&tenant, 1_059), &presented(), Some(&row), true),
            Ok(())
        );
    }

    #[test]
    fn a_redeemed_token_is_refused() {
        let tenant = tenant();
        let mut row = stored(1_000);
        row.consumed_at = Some(1_005);
        assert_eq!(
            decide(&request(&tenant, 1_010), &presented(), Some(&row), true),
            Err(Refusal::Used)
        );
    }

    #[test]
    fn a_token_for_another_tenant_guard_or_purpose_is_refused() {
        let tenant = tenant();
        let other = crate::pool::tests::tenant("globex");
        let row = stored(1_000);
        let token = presented();
        assert_eq!(
            decide(&request(&other, 1_010), &token, Some(&row), true),
            Err(Refusal::WrongTenant)
        );
        let mut guard = request(&tenant, 1_010);
        guard.guard = "admin";
        assert_eq!(
            decide(&guard, &token, Some(&row), true),
            Err(Refusal::WrongGuard)
        );
        let mut handoff = request(&tenant, 1_010);
        handoff.purpose = Purpose::Handoff;
        assert_eq!(
            decide(&handoff, &token, Some(&row), true),
            Err(Refusal::WrongPurpose)
        );
    }

    #[test]
    fn fails_closed_without_a_tenant_or_on_a_central_domain() {
        let tenant = tenant();
        let row = stored(1_000);
        let token = presented();
        let mut no_tenant = request(&tenant, 1_010);
        no_tenant.tenant = None;
        assert_eq!(
            decide(&no_tenant, &token, Some(&row), true),
            Err(Refusal::NoTenant)
        );
        let mut central = request(&tenant, 1_010);
        central.on_central_domain = true;
        assert_eq!(
            decide(&central, &token, Some(&row), true),
            Err(Refusal::CentralDomain)
        );
    }

    #[test]
    fn malformed_and_unknown_tokens_are_refused() {
        let tenant = tenant();
        let req = request(&tenant, 1_010);
        assert_eq!(decide(&req, "short", None, false), Err(Refusal::Malformed));
        assert_eq!(
            decide(&req, &presented(), None, false),
            Err(Refusal::UnknownToken)
        );
    }

    #[test]
    fn a_database_bound_token_needs_the_same_identity() {
        let tenant = tenant();
        let mut row = stored(1_000);
        row.tenant_identity = Some("db-1".to_owned());
        let token = presented();
        let mut req = request(&tenant, 1_010);
        req.tenant_identity = Some("db-2");
        assert_eq!(
            decide(&req, &token, Some(&row), true),
            Err(Refusal::WrongDatabase)
        );
        req.tenant_identity = Some("db-1");
        assert_eq!(decide(&req, &token, Some(&row), true), Ok(()));
    }

    #[test]
    fn debug_hides_the_hash_and_the_user() {
        let debug = format!("{:?}", stored(1_000));
        assert!(!debug.contains("hash"));
        assert!(!debug.contains("\"42\""));
    }
}
