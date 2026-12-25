//! Queued tenant mail on the framework queue (`laravel` feature).
//!
//! * Dispatch ([`queue_tenant_mail`]) validates the message and the tenant's settings now, seals the
//!   tenant id and the message together with the application key
//!   (`laravel-rust-core-0.5.0/src/crypt/mod.rs:68`) and pushes [`TenantMailJob`] to the tenant's
//!   queue (`PendingDispatch::on_queue`, `laravel-rust-queue-0.5.0/src/queue/dispatch.rs:89`).
//! * The tenant marker of `queue::stamp_dispatch` is neither read nor written: hidden context values
//!   are shared by every task spawned from one context
//!   (`laravel-rust-core-0.5.0/src/context/mod.rs:481`), so two mails queued at the same time for two
//!   tenants would overwrite each other's.
//! * The payload holds the tenant id, for display, and the sealed parts. It never holds a credential.
//! * The worker ([`TenantMailJob`]'s `handle`) opens the seal, requires the sealed tenant to equal the
//!   one shown, loads the tenant through [`TenantJobRuntime::scope_for`], refuses a tenant-mismatched
//!   queue and sends through the [`TenantMailService`]. Refusals fail the job (or delete it, as the
//!   runtime's policy says); a failed tenant lookup releases it with a jittered delay (it fails on
//!   `sync`); a sink failure is retried with backoff.
//!
//! The framework's own `mail::queue` job names a global mailer (`laravel-rust-notifications-0.5.0/
//! src/mail/pending.rs:461-464`) and cannot carry a tenant mailer, so this job replaces it for
//! tenant mail rather than wrapping it.

use std::fmt;
use std::sync::Arc;

use laravel::Error;
use laravel::queue::{Attempt, Queueable, job};

use super::{MailError, MailSink, Outgoing, QueuedMail, TenantMailers};
use crate::queue::{JobRefusal, TenantJobRuntime, TenantStamp, tenant_queue_name};
use crate::scope::TenantScope;
use release::refuse;

/// The mail registry and sink a worker sends with. Register one with `Registrar::instance` next to
/// [`TenantJobRuntime`]. It holds the tenants' settings, so `Debug` prints no content.
#[derive(Clone)]
pub struct TenantMailService {
    mailers: Arc<TenantMailers>,
    sink: Arc<dyn MailSink + Send + Sync>,
}

impl TenantMailService {
    /// Builds the service from settings and the caller's sink.
    pub fn new<S: MailSink + Send + Sync + 'static>(mailers: TenantMailers, sink: S) -> Self {
        Self {
            mailers: Arc::new(mailers),
            sink: Arc::new(sink),
        }
    }

    /// The settings, for dispatch-side validation.
    pub fn mailers(&self) -> &TenantMailers {
        &self.mailers
    }
}

impl fmt::Debug for TenantMailService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantMailService").finish_non_exhaustive()
    }
}

/// The queued job. Fields are private: build it with [`queue_tenant_mail`].
#[derive(Queueable)]
pub struct TenantMailJob {
    tenant: String,
    sealed: String,
}

impl fmt::Debug for TenantMailJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantMailJob")
            .field("tenant", &self.tenant)
            .finish_non_exhaustive()
    }
}

#[job(name = "tenancy_pro.mail.deliver.v1", tries = 5, backoff = [30.seconds(), 2.minutes()])]
impl TenantMailJob {
    async fn handle(self, attempt: &Attempt) -> laravel::Result<()> {
        run(self, attempt).await
    }
}

/// The tenant and its message in one sealed text, so neither can be swapped in a stored payload.
fn seal(tenant: &str, message: &Outgoing) -> laravel::Result<String> {
    laravel::crypt::encrypt((tenant, &message.to, &message.subject, &message.text))
}

/// Validates, seals and queues `message` on the tenant's own queue. Must run inside the
/// application (a request, a command or `Application::scope`). Nothing is queued when the tenant
/// has no settings or the message is invalid.
pub async fn queue_tenant_mail(
    scope: &TenantScope,
    mailers: &TenantMailers,
    message: Outgoing,
) -> laravel::Result<()> {
    let queued = QueuedMail::new(scope, mailers, message).map_err(|e| Error::msg(e.to_string()))?;
    let tenant = queued.tenant().as_str().to_owned();
    let sealed = seal(&tenant, queued.message())?;
    let pushed = laravel::queue::dispatch(TenantMailJob { tenant, sealed })
        .on_queue(tenant_queue_name(scope))
        .await?;
    // `None` means a unique lock skipped the job. This job is not unique; never report a skipped
    // mail as queued.
    if pushed.is_none() {
        return Err(Error::msg("the tenant mail job was not queued"));
    }
    Ok(())
}

async fn run(job: TenantMailJob, attempt: &Attempt) -> laravel::Result<()> {
    let Ok((tenant, to, subject, text)) =
        laravel::crypt::decrypt::<(String, Vec<String>, String, String)>(&job.sealed)
    else {
        attempt.fail(Error::msg("tenant mail payload cannot be opened"));
        return Ok(());
    };
    let stamp = match TenantStamp::from_payload(Some(&tenant)) {
        Ok(stamp) if stamp.id().as_str() == job.tenant => stamp,
        Ok(_) => {
            attempt.fail(JobRefusal::QueueMismatch);
            return Ok(());
        }
        Err(refusal) => {
            attempt.fail(refusal);
            return Ok(());
        }
    };
    let message = Outgoing { to, subject, text };
    let Ok(mail) = QueuedMail::from_parts(&tenant, message) else {
        attempt.fail(MailError::TenantMismatch);
        return Ok(());
    };
    let (Ok(runtime), Ok(service)) = (
        laravel::resolve::<TenantJobRuntime>().await,
        laravel::resolve::<TenantMailService>().await,
    ) else {
        attempt.fail(Error::msg("the tenant mail service is not registered"));
        return Ok(());
    };
    let scope = match runtime.scope_for(&stamp).await {
        Ok(scope) => scope,
        Err(refusal) => {
            refuse(attempt, refusal);
            return Ok(());
        }
    };
    match mail.deliver(&scope, attempt.queue(), &service.mailers, &*service.sink) {
        Ok(()) => Ok(()),
        // The sink's own text is dropped; the attempt is retried after the backoff.
        Err(MailError::DeliveryFailed) => Err(Error::msg(MailError::DeliveryFailed.to_string())),
        Err(refusal) => {
            attempt.fail(refusal);
            Ok(())
        }
    }
}

mod release;
#[cfg(test)]
mod retry_tests;
#[cfg(test)]
mod tests;
