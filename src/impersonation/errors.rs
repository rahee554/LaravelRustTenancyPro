// Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/impersonation.rs

//! The refusals of a consume and the errors of an issue.

use std::fmt;

/// Why a token was refused. Each refusal is final: nothing is signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// The request arrived on a central domain.
    CentralDomain,
    /// No tenant is in scope for the request.
    NoTenant,
    /// The tenant in scope is not servable (suspended, blocked or inactive).
    TenantNotServable,
    /// The token is not `selector.verifier` in the exact expected shape.
    Malformed,
    /// No stored row has this selector.
    UnknownToken,
    /// The verifier does not match the stored hash.
    WrongSecret,
    /// The token was issued for another purpose.
    WrongPurpose,
    /// The token was issued for another tenant.
    WrongTenant,
    /// The token was issued for another user type (session guard).
    WrongGuard,
    /// The tenant stores its database identity and the token was bound to another one.
    WrongDatabase,
    /// The stored redirect path is not a path on this host.
    BadRedirect,
    /// The token was already redeemed.
    Used,
    /// The token's lifetime has passed.
    Expired,
    /// The stored user ID names no user inside this tenant. Set by the caller.
    UserMissing,
    /// In single-database mode the user belongs to another tenant. Set by the caller.
    UserInOtherTenant,
}

impl Refusal {
    /// A fixed description, safe to log: it never includes the token.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::CentralDomain => "consumed on a central domain",
            Self::NoTenant => "no tenant in scope",
            Self::TenantNotServable => "the tenant is not active",
            Self::Malformed => "malformed token",
            Self::UnknownToken => "unknown token",
            Self::WrongSecret => "the token's secret doesn't match",
            Self::WrongPurpose => "made for another purpose",
            Self::WrongTenant => "made for another tenant",
            Self::WrongGuard => "made for another guard",
            Self::WrongDatabase => "made for another database of this tenant",
            Self::BadRedirect => "bad redirect path",
            Self::Used | Self::Expired => "expired or already used",
            Self::UserMissing => "the user doesn't exist in this tenant",
            Self::UserInOtherTenant => "the user belongs to another tenant",
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason())
    }
}

impl std::error::Error for Refusal {}

/// Why a token could not be issued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IssueError {
    /// The request asking for a token did not arrive on a central domain.
    NotCentralDomain,
    /// The application's policy did not approve the actor for this tenant and user.
    NotAuthorized,
    /// The tenant is not servable (suspended, blocked or inactive): no token is issued for it.
    TenantNotServable,
    /// The user ID is empty.
    EmptyUserId,
    /// `started_by` is empty: every token records who started it.
    EmptyStartedBy,
    /// The redirect path is not a path on the tenant's host.
    BadRedirect,
    /// The operating system could not supply random bytes.
    Random,
    /// The secret could not be hashed.
    Hash,
}

impl fmt::Display for IssueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotCentralDomain => "tokens are only issued from a central domain",
            Self::NotAuthorized => "the actor is not authorized to issue this token",
            Self::TenantNotServable => "the tenant is not active; no token is issued for it",
            Self::EmptyUserId => "an impersonation needs a user ID",
            Self::EmptyStartedBy => "an impersonation needs `started_by`: who started it",
            Self::BadRedirect => "invalid redirect path",
            Self::Random => "no random bytes for the token",
            Self::Hash => "the token's secret could not be hashed",
        })
    }
}

impl std::error::Error for IssueError {}
