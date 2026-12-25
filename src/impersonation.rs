// Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/impersonation.rs

//! Signing in to a tenant as one of its users, from the central application: support staff
//! opening a customer's account, say.
//!
//! The central side issues a **one-time token** for a tenant, a user, the session guard of that
//! user type and a redirect path, with a short lifetime (60 seconds by default, 15 minutes at
//! most). Only a hash of the token's secret half is stored centrally. The tenant's consume route
//! redeems it once, only on that tenant's own host and never on a central domain.
//!
//! The decisions here need no framework and no database. Both ends are part of the API:
//!
//! - **Issue.** [`AdminAuthorization::central_admin`] runs the application's central-admin
//!   policy (only on a central domain, never with an empty actor or user) and returns the
//!   witness that [`IssueRequest::new`] requires. Without it there is no request and no token.
//!   [`IssueRequest::validate`] and [`IssueRequest::row`] prepare the row to store.
//! - **Redeem.** [`accept`] checks a presented token against the stored row, in a fixed order,
//!   and returns the first [`Refusal`] or an [`Accepted`] token. [`finalize_redeem`] turns that
//!   into a [`SignIn`] (the user, guard and redirect) only after the row was marked used and the
//!   start audit record was written; an audit sink that fails refuses the sign-in.
//!
//! The caller does the rest, which is not in this crate's pure core: it reads the row by selector,
//! verifies the secret with `token::verify` (feature `laravel`), marks the row used with one
//! conditional update, in a transaction (see [`finalize_redeem`]), so that of two racing requests
//! exactly one wins, finds the user inside the tenant, and signs it in. The crate cannot know who is a central administrator: the policy is
//! the application's, but it is always asked.
//!
//! A tenant that is not servable (suspended, blocked or inactive: the rule of
//! [`TenantStatus::is_servable`], which [`crate::scope::TenantScope`] also applies) gets no token
//! and redeems none. [`audit`] writes a start and a stop record with the tenant id and the actor
//! and never the token. The start record is written by [`finalize_redeem`]; call
//! [`audit::record_stop`] when the session ends or expires, taking the actor and user from the
//! session data written at start ([`SignIn::started`]), never from request input. The `Tenant`
//! given to issue or redeem must be freshly loaded from the central store (redeem: from the
//! resolved `TenantContext`). Both sides' `now` comes from the caller, so clock skew between hosts
//! shifts a token's life within the 15-minute cap; prefer the database clock in the conditional
//! update.

use std::time::Duration;

use crate::tenant::{TenantId, TenantStatus};

pub mod audit;
mod authorization;
mod decide;
mod errors;
mod redeem;
pub mod token;

pub(crate) use authorization::Grant;
#[cfg(test)]
pub(crate) use authorization::approved;
pub use authorization::{AdminAuthorization, AuthorizationRequest};
pub(crate) use decide::decide;
pub use decide::{RedeemRequest, StoredToken};
pub use errors::{IssueError, Refusal};
pub use redeem::{Accepted, FinalizeError, SignIn, accept, finalize_redeem};

/// The session key that marks an impersonated session. The framework side writes it.
pub const SESSION_KEY: &str = "_tenancy_impersonation";

/// The lifetime of a token when the caller doesn't set one.
pub const DEFAULT_LIFETIME: Duration = Duration::from_secs(60);

/// The longest lifetime a token may have. Longer requests are capped to this.
pub const MAX_LIFETIME: Duration = Duration::from_secs(15 * 60);

/// Where the browser goes after a sign-in, unless the caller says otherwise.
pub const DEFAULT_REDIRECT: &str = "/";

/// The longest redirect path accepted.
const MAX_REDIRECT_LENGTH: usize = 2048;

/// What a token is for. Stored as text in the row's `purpose`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Purpose {
    /// Redeemed by the impersonation consume path, which marks the session impersonated.
    Impersonation,
    /// Redeemed by the login handoff path, a plain sign-in. See [`crate::handoff`].
    Handoff,
}

impl Purpose {
    /// The stored text for this purpose.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Impersonation => "impersonation",
            Self::Handoff => "handoff",
        }
    }
}

/// Clamps a requested lifetime to at least one second and at most [`MAX_LIFETIME`].
#[must_use]
pub fn clamp_lifetime(requested: Duration) -> Duration {
    requested.clamp(Duration::from_secs(1), MAX_LIFETIME)
}

/// Whether `path` is a path on the current host: one leading `/`, then no `/` or `\` right after
/// it, no backslash or control character anywhere, no scheme, and no encoded `//` or `/\` at the
/// start.
#[must_use]
pub fn valid_redirect(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    path.as_bytes().first() == Some(&b'/')
        && !matches!(path.as_bytes().get(1), Some(b'/' | b'\\'))
        && !path.chars().any(|c| c == '\\' || c.is_control())
        && path.len() <= MAX_REDIRECT_LENGTH
        && !lower.contains("%2f%2f")
        && !lower.starts_with("/%2f")
        && !lower.starts_with("/%5c")
}

/// What the central side asks for: the tenant, the user, the guard and the redirect. Built with
/// [`IssueRequest::new`] from an [`AdminAuthorization`], then passed to `token::issue` (feature
/// `laravel`).
#[derive(Debug)]
#[must_use = "nothing happens until the token is issued"]
pub struct IssueRequest {
    tenant: TenantId,
    tenant_status: TenantStatus,
    tenant_identity: Option<String>,
    user_id: String,
    guard: String,
    redirect: String,
    lifetime: Duration,
    started_by: String,
    purpose: Purpose,
}

impl IssueRequest {
    /// Impersonate the user `authorization` approved, in its tenant, to be signed in by the
    /// session guard `guard`. The authorization is required and used up: there is no way to
    /// issue a token without the application's central-admin policy approving it. The tenant's id
    /// and status, the user and the actor (`started_by`) all come from it;
    /// [`validate`](Self::validate) refuses a tenant that is not servable.
    pub fn new(authorization: AdminAuthorization, guard: impl Into<String>) -> Self {
        Self::from_grant(authorization.into_grant(), guard, Purpose::Impersonation)
    }

    /// A request for an approved grant and a purpose. Crate-internal: the handoff module builds
    /// its requests through it.
    pub(crate) fn from_grant(grant: Grant, guard: impl Into<String>, purpose: Purpose) -> Self {
        Self {
            tenant: grant.tenant,
            tenant_status: grant.tenant_status,
            tenant_identity: None,
            user_id: grant.user_id,
            guard: guard.into(),
            redirect: DEFAULT_REDIRECT.to_owned(),
            lifetime: DEFAULT_LIFETIME,
            started_by: grant.actor,
            purpose,
        }
    }

    /// Binds the token to the tenant's stored database identity, so it can't be used on a tenant
    /// provisioned again under the same id.
    pub fn bound_to_identity(mut self, identity: impl Into<String>) -> Self {
        self.tenant_identity = Some(identity.into());
        self
    }

    /// Where to send the browser once signed in: a path on the tenant's host, such as
    /// `/dashboard?tab=billing`.
    ///
    /// # Errors
    ///
    /// [`IssueError::BadRedirect`] unless [`valid_redirect`] accepts `path`.
    pub fn redirect_to(mut self, path: &str) -> Result<Self, IssueError> {
        if !valid_redirect(path) {
            return Err(IssueError::BadRedirect);
        }
        path.clone_into(&mut self.redirect);
        Ok(self)
    }

    /// How long the token works. Clamped by [`clamp_lifetime`].
    pub fn lifetime(mut self, lifetime: Duration) -> Self {
        self.lifetime = clamp_lifetime(lifetime);
        self
    }

    /// Checks everything issuing needs before a secret is generated.
    ///
    /// # Errors
    ///
    /// [`IssueError::TenantNotServable`], [`IssueError::EmptyUserId`],
    /// [`IssueError::EmptyStartedBy`] or [`IssueError::BadRedirect`].
    pub fn validate(&self) -> Result<(), IssueError> {
        if !self.tenant_status.is_servable() {
            return Err(IssueError::TenantNotServable);
        }
        if self.user_id.trim().is_empty() {
            return Err(IssueError::EmptyUserId);
        }
        if self.started_by.trim().is_empty() {
            return Err(IssueError::EmptyStartedBy);
        }
        if !valid_redirect(&self.redirect) {
            return Err(IssueError::BadRedirect);
        }
        Ok(())
    }

    /// The row to store centrally for this request, valid from `now` (Unix seconds).
    #[must_use]
    pub fn row(&self, selector: String, verifier_hash: String, now: i64) -> StoredToken {
        let seconds = i64::try_from(self.lifetime.as_secs()).unwrap_or(i64::MAX);
        StoredToken {
            selector,
            verifier_hash,
            tenant_id: self.tenant.as_str().to_owned(),
            tenant_identity: self.tenant_identity.clone(),
            user_id: self.user_id.clone(),
            guard: self.guard.clone(),
            redirect_path: self.redirect.clone(),
            started_by: self.started_by.clone(),
            purpose: self.purpose.as_str().to_owned(),
            expires_at: now.saturating_add(seconds),
            consumed_at: None,
        }
    }
}

#[cfg(test)]
mod status_tests;

#[cfg(test)]
mod tests {
    use super::authorization::approved;
    use super::*;
    use crate::tenant::Tenant;

    fn tenant() -> Tenant {
        crate::pool::tests::tenant("acme")
    }

    #[test]
    fn only_relative_paths_on_the_tenants_host_are_accepted() {
        for path in ["/", "/dashboard", "/a/b?c=d#e", "/x:y", "/caf%C3%A9"] {
            assert!(valid_redirect(path), "{path}");
        }
        for path in [
            "",
            "dashboard",
            "//evil.example",
            "/\\evil.example",
            "\\\\evil.example",
            "https://evil.example",
            "javascript:alert(1)",
            "/%2F%2Fevil.example",
            "/%5Cevil.example",
            "/a\nLocation: x",
            "/a\tb",
            " /dashboard",
        ] {
            assert!(!valid_redirect(path), "{path:?}");
        }
    }

    #[test]
    fn lifetime_is_at_least_one_second_and_at_most_fifteen_minutes() {
        assert_eq!(clamp_lifetime(Duration::ZERO), Duration::from_secs(1));
        assert_eq!(clamp_lifetime(DEFAULT_LIFETIME), Duration::from_secs(60));
        assert_eq!(clamp_lifetime(Duration::from_secs(3600)), MAX_LIFETIME);
    }

    #[test]
    fn an_approved_request_records_the_approved_actor_and_user() {
        let request = IssueRequest::new(approved(&tenant(), "42"), "web");
        assert_eq!(request.validate(), Ok(()));
        let row = request.row("a".repeat(24), "hash".to_owned(), 1_000);
        assert_eq!(row.started_by, "support:7");
        assert_eq!(row.user_id, "42");
        assert_eq!(row.tenant_id, "acme");
        assert_eq!(row.purpose, Purpose::Impersonation.as_str());
    }

    #[test]
    fn a_requested_hour_is_stored_as_fifteen_minutes() {
        let request =
            IssueRequest::new(approved(&tenant(), "42"), "web").lifetime(Duration::from_secs(3600));
        let row = request.row("a".repeat(24), "hash".to_owned(), 1_000);
        assert_eq!(row.expires_at, 1_000 + 900);
    }

    #[test]
    fn a_bad_redirect_is_refused_when_set() {
        let set = IssueRequest::new(approved(&tenant(), "42"), "web").redirect_to("//evil.example");
        assert!(matches!(set, Err(IssueError::BadRedirect)));
    }
}
