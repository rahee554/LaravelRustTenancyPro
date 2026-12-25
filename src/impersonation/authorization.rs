//! Who may issue a token: the witness that the central application authorized it.
//!
//! An [`super::IssueRequest`] can only be built from an [`AdminAuthorization`], and a handoff
//! request only from a [`crate::handoff::HandoffAuthorization`]. Neither has a public field, a
//! `Default` or a `Clone`, so the only way to get one is its check function, which:
//!
//! 1. refuses a request that did not arrive on a central domain ([`IssueError::NotCentralDomain`]);
//! 2. refuses an empty actor or user ID ([`IssueError::EmptyStartedBy`], [`IssueError::EmptyUserId`]);
//! 3. calls the application's own policy with the full [`AuthorizationRequest`], and refuses
//!    unless it returns `true` ([`IssueError::NotAuthorized`]).
//!
//! The crate still cannot know who is a central administrator: that policy is the application's.
//! What the crate guarantees is that no token is issued without the policy having been asked,
//! and that the actor written on the row and in the audit trail is the one the policy approved.
//! Compute every input from the authenticated central session and the freshly loaded tenant,
//! never from request input. A check that needs I/O runs first; pass its result through the
//! closure (`|_| allowed`).

use std::fmt;

use super::IssueError;
use crate::tenant::{Tenant, TenantId, TenantStatus};

/// What the application's policy is asked to approve.
#[derive(Debug, Clone, Copy)]
pub struct AuthorizationRequest<'a> {
    /// Whether the request that wants the token arrived on a central domain. Tokens are only
    /// issued from the central application.
    pub on_central_domain: bool,
    /// The signed-in central user asking, such as `support:7`. Recorded as the token's
    /// `started_by` and as the audit actor. Ignored for a handoff, whose actor is fixed.
    pub actor: &'a str,
    /// The tenant, freshly loaded from the central store.
    pub tenant: &'a Tenant,
    /// The tenant user the token signs in as.
    pub user_id: &'a str,
}

/// What an authorization grants: one tenant, one user, one actor. Crate-internal.
pub(crate) struct Grant {
    pub(crate) tenant: TenantId,
    pub(crate) tenant_status: TenantStatus,
    pub(crate) user_id: String,
    pub(crate) actor: String,
}

impl Grant {
    /// Runs the fixed checks, then `policy`. `actor` is the actor to record.
    pub(crate) fn check(
        request: &AuthorizationRequest<'_>,
        actor: &str,
        policy: impl FnOnce(&AuthorizationRequest<'_>) -> bool,
    ) -> Result<Self, IssueError> {
        if !request.on_central_domain {
            return Err(IssueError::NotCentralDomain);
        }
        if actor.trim().is_empty() {
            return Err(IssueError::EmptyStartedBy);
        }
        if request.user_id.trim().is_empty() {
            return Err(IssueError::EmptyUserId);
        }
        if !policy(request) {
            return Err(IssueError::NotAuthorized);
        }
        Ok(Self {
            tenant: request.tenant.id.clone(),
            tenant_status: request.tenant.status,
            user_id: request.user_id.to_owned(),
            actor: actor.to_owned(),
        })
    }
}

/// Proof that the application's central-administrator policy approved one impersonation: this
/// actor, as this user, in this tenant. Required by [`super::IssueRequest::new`] and used up by
/// it, so one approval makes one request.
#[must_use = "an authorization does nothing until a request is built from it"]
pub struct AdminAuthorization {
    grant: Grant,
}

impl AdminAuthorization {
    /// Asks `is_central_admin` whether `request.actor` may impersonate `request.user_id` of
    /// `request.tenant`. Call it in the central application with the actor taken from the
    /// authenticated session; `is_central_admin` is the application's own rule (a role, a
    /// permission, a support-team flag).
    ///
    /// # Errors
    ///
    /// In this order: [`IssueError::NotCentralDomain`], [`IssueError::EmptyStartedBy`],
    /// [`IssueError::EmptyUserId`], or [`IssueError::NotAuthorized`] when the policy says no.
    /// The policy is not called when an earlier check fails.
    pub fn central_admin(
        request: &AuthorizationRequest<'_>,
        is_central_admin: impl FnOnce(&AuthorizationRequest<'_>) -> bool,
    ) -> Result<Self, IssueError> {
        Grant::check(request, request.actor, is_central_admin).map(|grant| Self { grant })
    }

    /// The approved actor.
    #[must_use]
    pub fn actor(&self) -> &str {
        &self.grant.actor
    }

    /// The tenant the approval is for.
    #[must_use]
    pub const fn tenant(&self) -> &TenantId {
        &self.grant.tenant
    }

    pub(crate) fn into_grant(self) -> Grant {
        self.grant
    }
}

impl fmt::Debug for AdminAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdminAuthorization")
            .field("tenant", &self.grant.tenant)
            .finish_non_exhaustive()
    }
}

/// An approved impersonation for tests: actor `support:7`, user `user_id`, on a central domain.
#[cfg(test)]
pub(crate) fn approved(tenant: &Tenant, user_id: &str) -> AdminAuthorization {
    let request = AuthorizationRequest {
        on_central_domain: true,
        actor: "support:7",
        tenant,
        user_id,
    };
    AdminAuthorization::central_admin(&request, |_| true).expect("approved")
}

#[cfg(test)]
#[path = "authorization_tests.rs"]
mod tests;
