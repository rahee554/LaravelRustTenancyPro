//! Tenant-stamped queued mail, framework-free.
//!
//! A [`QueuedMail`] holds the tenant stamp and the message, never a credential: the worker
//! resolves the sender and transport again from the tenant's own settings, so a rotated key or a
//! removed tenant is seen at send time, and the queue payload cannot leak a secret.

use super::{MailError, MailSink, Outgoing, TenantMailers};
use crate::queue::{TenantStamp, queue_name_of, tenant_of_queue};
use crate::scope::TenantScope;
use crate::tenant::TenantId;

/// One message waiting on a tenant's queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedMail {
    stamp: TenantStamp,
    message: Outgoing,
}

impl QueuedMail {
    /// Stamps `message` for the tenant of `scope`. Refused now, not on the worker, when the
    /// recipients or subject are invalid, the tenant's recorded status is not `Active`, or the
    /// tenant has no mail settings (fail closed).
    pub fn new(
        scope: &TenantScope,
        mailers: &TenantMailers,
        message: Outgoing,
    ) -> Result<Self, MailError> {
        mailers.resolve(scope, message.clone())?;
        Ok(Self {
            stamp: TenantStamp::new(scope),
            message,
        })
    }

    /// Rebuilds from stored parts. A missing or malformed tenant text is refused.
    pub fn from_parts(raw_tenant: &str, message: Outgoing) -> Result<Self, MailError> {
        let stamp =
            TenantStamp::from_payload(Some(raw_tenant)).map_err(|_| MailError::TenantMismatch)?;
        Ok(Self { stamp, message })
    }

    /// The stamped tenant.
    pub fn tenant(&self) -> &TenantId {
        self.stamp.id()
    }

    /// The tenant's own queue, `tenant-<id>`, the same name `tenant_queue_name` gives.
    pub fn queue_name(&self) -> String {
        queue_name_of(self.stamp.id())
    }

    /// The message.
    pub fn message(&self) -> &Outgoing {
        &self.message
    }

    /// Delivers for `scope`, the tenant the worker restored. Refused when that tenant is not the
    /// stamped one, or when `queue` is another tenant's queue. Recipients are checked again, and
    /// the tenant's settings are read now.
    pub fn deliver<S: MailSink + ?Sized>(
        &self,
        scope: &TenantScope,
        queue: &str,
        mailers: &TenantMailers,
        sink: &S,
    ) -> Result<(), MailError> {
        if scope.tenant_id() != self.stamp.id()
            || tenant_of_queue(queue).is_some_and(|q| q != *self.stamp.id())
        {
            return Err(MailError::TenantMismatch);
        }
        mailers.send_as(scope, self.message.clone(), sink)
    }
}

#[cfg(test)]
mod tests;
