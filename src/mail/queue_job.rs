//! Queued tenant mail on the framework queue (`laravel` feature).
//!
//! * Dispatch ([`queue_tenant_mail`]) validates the message and the tenant's settings now, writes
//!   the tenant marker into the hidden context (`laravel-rust-core-0.4.0/src/context/values.rs:60`,
//!   copied into the payload at `laravel-rust-queue-0.4.0/src/queue/payload.rs:108-116`), seals the
//!   message with the application key (`laravel-rust-core-0.4.0/src/crypt/mod.rs:68`) and pushes
//!   [`TenantMailJob`] to the tenant's queue (`PendingDispatch::on_queue`,
//!   `laravel-rust-queue-0.4.0/src/queue/dispatch.rs:85`).
//! * The payload holds the tenant id and the sealed message. It never holds a credential.
//! * The worker ([`TenantMailJob`]'s `handle`) reads the marker, requires it to equal the job's
//!   tenant, loads the tenant through [`TenantJobRuntime::scope_for`], refuses a tenant-mismatched
//!   queue and sends through the [`TenantMailService`]. Refusals fail the job (or delete it, as the
//!   runtime's policy says); a sink failure is retried with backoff.
//!
//! The framework's own `mail::queue` job names a global mailer (`laravel-rust-notifications-0.4.0/
//! src/mail/pending.rs:408-411`) and cannot carry a tenant mailer, so this job replaces it for
//! tenant mail rather than wrapping it.

use std::fmt;
use std::sync::Arc;

use laravel::Error;
use laravel::context::{Context, add_hidden, get_hidden};
use laravel::queue::{Attempt, Queueable, job};

use super::{MailError, MailSink, Outgoing, QueuedMail, TenantMailers};
use crate::queue::{
    JobRefusal, RefusalAction, TENANT_MARKER, TenantJobRuntime, TenantStamp, tenant_queue_name,
};
use crate::scope::TenantScope;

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

/// Validates, stamps, seals and queues `message` on the tenant's own queue. Must run inside the
/// application (a request, a command or `Application::scope`). Nothing is queued when the tenant
/// has no settings or the message is invalid.
pub async fn queue_tenant_mail(
    scope: &TenantScope,
    mailers: &TenantMailers,
    message: Outgoing,
) -> laravel::Result<()> {
    let queued = QueuedMail::new(scope, mailers, message).map_err(|e| Error::msg(e.to_string()))?;
    let m = queued.message();
    let sealed = laravel::crypt::encrypt((&m.to, &m.subject, &m.text))?;
    add_hidden(TENANT_MARKER, queued.tenant().as_str());
    let job = TenantMailJob {
        tenant: queued.tenant().as_str().to_owned(),
        sealed,
    };
    laravel::queue::dispatch(job)
        .on_queue(tenant_queue_name(scope))
        .await?;
    Ok(())
}

fn refuse(attempt: &Attempt, refusal: JobRefusal) {
    match refusal.action() {
        RefusalAction::Fail => attempt.fail(refusal),
        RefusalAction::Discard => attempt.delete(),
    }
}

async fn run(job: TenantMailJob, attempt: &Attempt) -> laravel::Result<()> {
    let Ok((to, subject, text)) =
        laravel::crypt::decrypt::<(Vec<String>, String, String)>(&job.sealed)
    else {
        attempt.fail(Error::msg("tenant mail payload cannot be opened"));
        return Ok(());
    };
    let message = Outgoing { to, subject, text };
    let Ok(mail) = QueuedMail::from_parts(&job.tenant, message) else {
        attempt.fail(MailError::TenantMismatch);
        return Ok(());
    };
    let raw = Context::current().and_then(|_| get_hidden::<String>(TENANT_MARKER));
    let stamp = match TenantStamp::from_payload(raw.as_deref()) {
        Ok(stamp) if stamp.id() == mail.tenant() => stamp,
        Ok(_) => {
            attempt.fail(JobRefusal::QueueMismatch);
            return Ok(());
        }
        Err(refusal) => {
            attempt.fail(refusal);
            return Ok(());
        }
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

#[cfg(test)]
mod tests;
