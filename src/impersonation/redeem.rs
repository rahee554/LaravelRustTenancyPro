//! Redeeming an impersonation token, with the start audit record as part of the API.
//!
//! The consume route calls [`accept`] with the row it read by selector and the result of
//! `token::verify`. On `Ok` it marks the row used with one conditional update (`... WHERE
//! selector = ? AND consumed_at IS NULL`), then calls [`finalize_redeem`] with whether that update
//! changed a row and the application's audit sink. Only then does it get the [`SignIn`]: the user,
//! guard and redirect to sign in with. A lost race refuses ([`Refusal::Used`]), and a sink that
//! fails to write the start record refuses too: the token is spent and nobody is signed in.
//!
//! Run the mark-used update inside a transaction (`Connection::transaction`), and pass on its error
//! instead of calling [`finalize_redeem`] with `false`. Outside a transaction the framework sends a
//! query again when the connection is lost (`laravel-rust-database-0.5.0/src/db/query.rs:342-343`).
//! If only the reply was lost, the second update changes no row, so the first and only use of the
//! token is reported as [`Refusal::Used`]. In a transaction nothing is sent twice and a lost
//! connection is an error: nobody is signed in, and the token may or may not be spent, so ask for a
//! new one.

use std::fmt;

use super::audit::{ImpersonationAudit, record_start};
use super::{Purpose, RedeemRequest, Refusal, StoredToken, decide};
use crate::logging::Redactor;

/// An impersonation token that passed every check of [`accept`]. Only `accept` makes one, and
/// [`finalize_redeem`] uses it up.
#[derive(Debug)]
#[must_use = "an accepted token signs nobody in until it is finalized"]
pub struct Accepted<'a> {
    stored: &'a StoredToken,
}

impl Accepted<'_> {
    /// The row's selector, for the conditional mark-used update.
    #[must_use]
    pub fn selector(&self) -> &str {
        &self.stored.selector
    }
}

/// Checks a presented impersonation token against the request, in the fixed order of the
/// crate's decision (central domain, no tenant, tenant not servable, malformed, unknown, wrong
/// secret, wrong purpose, wrong tenant, wrong guard, wrong database, bad redirect, used, expired).
/// The purpose is always [`Purpose::Impersonation`], whatever `request.purpose` says: a handoff
/// token is refused with [`Refusal::WrongPurpose`].
///
/// `found` is the row with the presented token's selector, if any. `secret_matches` is the
/// result of verifying the secret against `found`'s hash; the caller computes it, because
/// verification is asynchronous.
///
/// # Errors
///
/// The first [`Refusal`] that applies.
pub fn accept<'a>(
    request: &RedeemRequest<'_>,
    presented: &str,
    found: Option<&'a StoredToken>,
    secret_matches: bool,
) -> Result<Accepted<'a>, Refusal> {
    let mut impersonation = *request;
    impersonation.purpose = Purpose::Impersonation;
    decide(&impersonation, presented, found, secret_matches)?;
    let stored = found.ok_or(Refusal::UnknownToken)?;
    Ok(Accepted { stored })
}

/// What to sign in with, returned only once the start record was written.
#[non_exhaustive]
pub struct SignIn {
    /// The user to sign in, as the user type's ID displays. Find it inside the tenant; if it is
    /// missing, refuse with [`Refusal::UserMissing`] and write the stop record.
    pub user_id: String,
    /// The session guard that signs the user in.
    pub guard: String,
    /// Where to send the browser afterwards: a path on the tenant's host.
    pub redirect_path: String,
    /// The start record written to the audit sink. Keep its actor and user in the session
    /// (under [`super::SESSION_KEY`]) for [`super::audit::record_stop`].
    pub started: ImpersonationAudit,
}

impl fmt::Debug for SignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignIn")
            .field("tenant", &self.started.tenant)
            .field("guard", &self.guard)
            .field("redirect_path", &self.redirect_path)
            .finish_non_exhaustive()
    }
}

/// Why an accepted token did not sign anyone in.
#[derive(Debug)]
#[non_exhaustive]
pub enum FinalizeError<E> {
    /// The mark-used update changed no row: another request redeemed it first.
    Refused(Refusal),
    /// The audit sink could not write the start record. The token is spent; nobody is signed in.
    Audit(E),
}

impl<E> fmt::Display for FinalizeError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(refusal) => f.write_str(refusal.reason()),
            Self::Audit(_) => {
                f.write_str("the impersonation start could not be audited; nobody is signed in")
            }
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for FinalizeError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Refused(refusal) => Some(refusal),
            Self::Audit(error) => Some(error),
        }
    }
}

/// Completes a redemption. `marked_used` is whether the caller's conditional mark-used update,
/// run in a transaction (see the module documentation), changed the row. Writes the start record to
/// `sink` at `at` (Unix seconds), redacted by `redactor`, and returns the [`SignIn`] only if the
/// sink succeeded. Fails closed: a lost race or an audit write that fails signs nobody in.
///
/// # Errors
///
/// [`FinalizeError::Refused`] with [`Refusal::Used`] when `marked_used` is false (the sink is not
/// called), or [`FinalizeError::Audit`] with the sink's error.
pub fn finalize_redeem<E>(
    accepted: Accepted<'_>,
    marked_used: bool,
    at: i64,
    redactor: &Redactor,
    sink: impl FnOnce(&str) -> Result<(), E>,
) -> Result<SignIn, FinalizeError<E>> {
    if !marked_used {
        return Err(FinalizeError::Refused(Refusal::Used));
    }
    let stored = accepted.stored;
    let started = record_start(stored, at, redactor, sink).map_err(FinalizeError::Audit)?;
    Ok(SignIn {
        user_id: stored.user_id.clone(),
        guard: stored.guard.clone(),
        redirect_path: stored.redirect_path.clone(),
        started,
    })
}

#[cfg(test)]
#[path = "redeem_tests.rs"]
mod tests;
