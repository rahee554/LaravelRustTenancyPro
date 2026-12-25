//! Framework-free tenant mail queue (MAIL-QUEUE-001): the dispatch and the worker halves.
//!
//! * [`dispatch_mail`] runs in a tenant request. It checks the message against the tenant's
//!   settings and recorded status now, then pushes it onto `tenant-<id>` through the caller's
//!   [`MailQueue`]. The caller cannot choose the queue, and the payload holds no credential.
//! * [`work_mail`] is one worker pass. It refuses a mail popped from any queue but its own
//!   tenant's (another tenant's queue or a central one), restores the stamped tenant through the
//!   application's trusted loader, so a tenant suspended, blocked or removed after dispatch is
//!   refused with its live status, and only then sends with that tenant's settings, read now.
//!
//! With the `laravel` feature, `queue_tenant_mail` and `TenantMailJob` do the same on the
//! framework queue.

use std::fmt;
use std::future::Future;

use super::{MailError, MailSink, Outgoing, QueuedMail, TenantMailers};
use crate::queue::{JobPolicy, JobRefusal, TenantStamp, restore_tenant, tenant_of_queue};
use crate::scope::TenantScope;
use crate::tenant::{Tenant, TenantId};

/// The caller's queue backend for tenant mail.
pub trait MailQueue {
    /// Pushes `mail` onto the queue named `queue`. The error text is dropped.
    fn push(&self, queue: &str, mail: QueuedMail) -> Result<(), String>;
}

/// Why tenant mail was not queued, or not sent by the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum QueuedMailError {
    /// The mail was refused (no settings, a status that is not `Active`, an invalid message, a
    /// tenant mismatch) or its delivery failed.
    Mail(MailError),
    /// The worker did not restore the tenant (missing, unknown, not active, lookup failed), or the
    /// queue is not the stamped tenant's own queue.
    Refused(JobRefusal),
    /// The queue backend refused the push. Its own text is dropped.
    QueueUnavailable,
}

impl fmt::Display for QueuedMailError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mail(e) => e.fmt(f),
            Self::Refused(r) => r.fmt(f),
            Self::QueueUnavailable => f.write_str("tenant mail queue refused the message"),
        }
    }
}

impl std::error::Error for QueuedMailError {}

/// Stamps `message` for the tenant of `scope` and pushes it onto that tenant's own queue. Returns
/// the queue name. Nothing is pushed when the tenant has no settings, its recorded status is not
/// `Active`, or the message is invalid (fail closed).
pub fn dispatch_mail<Q: MailQueue + ?Sized>(
    scope: &TenantScope,
    mailers: &TenantMailers,
    message: Outgoing,
    queue: &Q,
) -> Result<String, QueuedMailError> {
    let mail = QueuedMail::new(scope, mailers, message).map_err(QueuedMailError::Mail)?;
    let name = mail.queue_name();
    queue
        .push(&name, mail)
        .map_err(|_| QueuedMailError::QueueUnavailable)?;
    Ok(name)
}

/// One worker pass over `mail`, popped from `queue`.
///
/// Refused, with nothing sent, when `queue` is not the stamped tenant's queue, when `loader`
/// does not return that tenant or returns it not `Active`, or when [`TenantMailers`] refuses it
/// (no settings, a recorded status that is not `Active`). Pass the same trusted registry loader
/// the request path uses (see `queue::restore_tenant`).
pub async fn work_mail<F, Fut, E, S>(
    queue: &str,
    mail: &QueuedMail,
    policy: JobPolicy,
    loader: F,
    mailers: &TenantMailers,
    sink: &S,
) -> Result<(), QueuedMailError>
where
    F: FnOnce(TenantId) -> Fut,
    Fut: Future<Output = Result<Option<Tenant>, E>>,
    S: MailSink + ?Sized,
{
    if tenant_of_queue(queue).as_ref() != Some(mail.tenant()) {
        return Err(QueuedMailError::Refused(JobRefusal::QueueMismatch));
    }
    let stamp = TenantStamp::from_payload(Some(mail.tenant().as_str()))
        .map_err(QueuedMailError::Refused)?;
    let context = restore_tenant(&stamp, policy, loader)
        .await
        .map_err(QueuedMailError::Refused)?;
    let scope = TenantScope::of(&context)
        .map_err(|_| QueuedMailError::Mail(MailError::TenantNotServable))?;
    mail.deliver(&scope, queue, mailers, sink)
        .map_err(QueuedMailError::Mail)
}
