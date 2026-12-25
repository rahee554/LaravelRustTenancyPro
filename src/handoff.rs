// Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/handoff.rs

//! Login handoff: a user signed in on the central domain continues, signed in, on their tenant's
//! own domain.
//!
//! **Experimental.** It signs a user in on a tenant's domain from a token made on the central
//! domain, and has not had an independent review.
//!
//! Cookies don't cross from `example.com` to `acme.example.com`, so a sign-in on the central
//! domain doesn't reach the tenant. A handoff carries it across with the same one-time tokens as
//! [`crate::impersonation`], and the same checks, but the session isn't marked impersonated: the
//! user is signed in as themselves.
//!
//! The central side first gets a [`HandoffAuthorization`] from
//! [`HandoffAuthorization::signed_in_user`], then issues a token with [`request`] for the user
//! type's session guard. A tenant route redeems it through [`redeem`]: once, atomically, only on
//! that tenant's host and never on a central domain.
//!
//! **The application decides who is who.** `signed_in_user` asks the application's own check
//! that the user signed in on the central domain is the tenant user it names; without that
//! approval there is no request and no token. Never take the user ID or the tenant from the
//! request.
//!
//! The token's row carries a `purpose`, so a handoff token can't be redeemed as an impersonation
//! and the reverse. The migration that adds that column is the framework side's.

use std::fmt;

use crate::impersonation::{
    AuthorizationRequest, Grant, IssueError, IssueRequest, Purpose, RedeemRequest, Refusal,
    StoredToken, decide,
};

/// Who a handoff token records as its starter.
pub const STARTED_BY: &str = "handoff";

/// Proof that the application confirmed the central user is the tenant user a handoff signs in
/// as. Required by [`request`] and used up by it.
#[must_use = "an authorization does nothing until a request is built from it"]
pub struct HandoffAuthorization {
    grant: Grant,
}

impl HandoffAuthorization {
    /// Asks `is_that_user` whether the user signed in on the central domain is
    /// `request.user_id` of `request.tenant`. `request.actor` is ignored: a handoff always
    /// records [`STARTED_BY`].
    ///
    /// # Errors
    ///
    /// In this order: [`IssueError::NotCentralDomain`], [`IssueError::EmptyUserId`], or
    /// [`IssueError::NotAuthorized`] when the check says no. The check is not called when an
    /// earlier one fails.
    pub fn signed_in_user(
        request: &AuthorizationRequest<'_>,
        is_that_user: impl FnOnce(&AuthorizationRequest<'_>) -> bool,
    ) -> Result<Self, IssueError> {
        Grant::check(request, STARTED_BY, is_that_user).map(|grant| Self { grant })
    }
}

impl fmt::Debug for HandoffAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandoffAuthorization")
            .field("tenant", &self.grant.tenant)
            .finish_non_exhaustive()
    }
}

/// A handoff request for the user `authorization` approved, signed in by the session guard
/// `guard`. Set the redirect and lifetime on it as for an impersonation, then issue it with
/// `impersonation::token::issue` (feature `laravel`). A tenant that is not servable is refused
/// there, as for an impersonation.
pub fn request(authorization: HandoffAuthorization, guard: impl Into<String>) -> IssueRequest {
    IssueRequest::from_grant(authorization.grant, guard, Purpose::Handoff)
}

/// Completed when a handoff token is redeemed, before the user is signed in. A listener that
/// fails stops the sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffCompleted {
    /// The tenant the user was signed in to.
    pub tenant: String,
    /// The user signed in, as the user type's ID displays.
    pub user_id: String,
    /// When, in Unix seconds.
    pub at: i64,
}

/// Checks a presented handoff token, exactly as [`crate::impersonation::accept`] does, but only
/// for [`Purpose::Handoff`]: an impersonation token is refused with [`Refusal::WrongPurpose`].
/// On `Ok`, mark the row used with one conditional update and sign in only if it changed a row.
///
/// Run that update inside a transaction, and treat its error as a failure, not as a used token.
/// Outside a transaction the framework sends a query again after a lost connection, and the second
/// update changes no row, so a valid first use would look like a used token
/// (see [`crate::impersonation::finalize_redeem`]).
///
/// # Errors
///
/// As [`crate::impersonation::accept`].
pub fn redeem(
    request: &RedeemRequest<'_>,
    presented: &str,
    found: Option<&StoredToken>,
    secret_matches: bool,
) -> Result<(), Refusal> {
    let mut handoff = *request;
    handoff.purpose = Purpose::Handoff;
    decide(&handoff, presented, found, secret_matches)
}

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod tests;
