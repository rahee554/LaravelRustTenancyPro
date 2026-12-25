//! The audit trail of impersonations: one log record when a session starts (a token is redeemed)
//! and one when it stops.
//!
//! A record carries the tenant id, the actor (who started it: the row's `started_by`), the
//! impersonated user and the time. It never carries the token, its selector or the stored hash:
//! [`ImpersonationAudit`] has no field for them. The line is built by the crate's own log
//! renderer ([`crate::logging`]), so it is redacted and escaped like every other line this crate
//! formats, then handed to the caller's sink, which writes it to the application's log.
//!
//! The framework has no public log-writing call this crate can use without a new dependency, so
//! the sink is a closure: an application forwards the line to its logger (for example a
//! `tracing::info!("{line}")`). The start sink returns a `Result`: when it cannot write the
//! record, [`super::finalize_redeem`] fails closed and nobody is signed in.

use super::StoredToken;
use crate::logging::{Redactor, render};
use crate::tenant::TenantId;

/// The level written on every audit line.
pub const LEVEL: &str = "INFO";

/// Whether the impersonation started or stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuditKind {
    /// A token was redeemed and the impersonated session began.
    Started,
    /// The impersonated session ended.
    Stopped,
}

impl AuditKind {
    /// The message of the audit line.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Started => "impersonation.started",
            Self::Stopped => "impersonation.stopped",
        }
    }
}

/// One audit record. It holds no token, selector or hash, so none can reach the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpersonationAudit {
    /// The tenant the session was in.
    pub tenant: String,
    /// Who started the impersonation (the row's `started_by`).
    pub actor: String,
    /// The impersonated user, as the user type's ID displays.
    pub user_id: String,
    /// Started or stopped.
    pub kind: AuditKind,
    /// When, in Unix seconds.
    pub at: i64,
}

impl ImpersonationAudit {
    /// The start record for a redeemed token: its tenant, actor and user, at `at`.
    #[must_use]
    pub fn started(stored: &StoredToken, at: i64) -> Self {
        Self {
            tenant: stored.tenant_id.clone(),
            actor: stored.started_by.clone(),
            user_id: stored.user_id.clone(),
            kind: AuditKind::Started,
            at,
        }
    }

    /// The stop record for an impersonated session of `user_id` in `tenant`, started by `actor`.
    #[must_use]
    pub fn stopped(
        tenant: &TenantId,
        actor: impl Into<String>,
        user_id: impl Into<String>,
        at: i64,
    ) -> Self {
        Self {
            tenant: tenant.as_str().to_owned(),
            actor: actor.into(),
            user_id: user_id.into(),
            kind: AuditKind::Stopped,
            at,
        }
    }

    /// The log line: `INFO impersonation.<kind> actor=.. user=.. at=.. tenant=<id>`, redacted and
    /// escaped by the crate's log renderer.
    #[must_use]
    pub fn line(&self, redactor: &Redactor) -> String {
        render(
            LEVEL,
            self.kind.as_str(),
            &[
                ("actor", &self.actor),
                ("user", &self.user_id),
                ("at", &self.at),
            ],
            Some(&self.tenant),
            redactor,
        )
    }
}

/// Logs the start of an impersonation. Crate-internal: [`super::finalize_redeem`] calls it once
/// the token was accepted and the row was marked used, and signs nobody in unless it succeeds.
/// Writes one line to `sink` and returns the record, or the sink's error.
pub(crate) fn record_start<E>(
    stored: &StoredToken,
    at: i64,
    redactor: &Redactor,
    sink: impl FnOnce(&str) -> Result<(), E>,
) -> Result<ImpersonationAudit, E> {
    let event = ImpersonationAudit::started(stored, at);
    sink(&event.line(redactor))?;
    Ok(event)
}

/// Logs the end of an impersonation, when the impersonated session is left or expires. Writes
/// one line to `sink` and returns the record.
pub fn record_stop(
    tenant: &TenantId,
    actor: &str,
    user_id: &str,
    at: i64,
    redactor: &Redactor,
    sink: impl FnOnce(&str),
) -> ImpersonationAudit {
    let event = ImpersonationAudit::stopped(tenant, actor, user_id, at);
    sink(&event.line(redactor));
    event
}

#[cfg(test)]
#[path = "audit_tests.rs"]
mod tests;
