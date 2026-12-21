//! Tenant-specific mail configuration without global mutation (ISO-MAIL-001).
//!
//! The framework registers its mailers once, at boot, in the global `mail` config section
//! (`laravel-rust-core-0.4.0/src/config/mail.rs:44-59`), and has no API to add a mailer or a
//! transport for one request. So this crate keeps a descriptor per tenant ([`TenantMailSettings`]),
//! resolves it with [`TenantMailers::resolve`] and never writes the global section. Sending goes
//! through a [`MailSink`], a seam the caller implements. This crate ships no transport and sends
//! nothing itself; the `laravel` feature only builds framework `MailerConfig` and `Message` values
//! (`tenant_mailer_config`, `tenant_message`) from a tenant's settings for the caller's sink to use.
//! A tenant with no settings cannot send: there is no fallback to the application's default
//! mailer or sender.
//!
//! Queued mail ([`QueuedMail`], [`dispatch_mail`] and [`work_mail`], and with the `laravel`
//! feature `queue_tenant_mail` and `TenantMailJob`) is stamped with the tenant, placed on the
//! tenant's own queue, and re-resolved against the tenant's settings on the worker, after the
//! tenant is reloaded and its live status checked. No credential enters the queue payload. See
//! `docs/DECISIONS/ADR-0007-tenant-mail.md`.
//!
//! # Checks on every resolve and send
//!
//! * **Scope.** [`TenantMailers::resolve`], [`TenantMailers::resolve_from`],
//!   [`TenantMailers::send_as`] and [`TenantMailers::send_from`] take a [`TenantScope`], which
//!   exists only for an active resolved tenant, so they cannot name a tenant by bare id.
//! * **Status (ADR-0004), fail closed.** A status recorded with [`TenantMailers::set_status`] that
//!   is not `Active` refuses the mail with [`MailError::TenantNotServable`], even when the
//!   settings are present. Replacing a tenant's settings does not reset its status.
//! * **Sender.** Mail always leaves with the tenant's configured sender. A caller that names a
//!   `From` ([`TenantMailers::send_from`]) is refused with [`MailError::SenderMismatch`] unless it
//!   equals that sender. One sender per tenant; several verified senders are deferred.
//! * **Secrets.** The API key is a [`Secret`]; `Debug` of a transport prints only the endpoint's
//!   scheme and host. A sink's error text is dropped ([`MailError::DeliveryFailed`]).
//!
//! # Limits (not enforced here)
//!
//! * No per-tenant framework transport exists. Mailers are built once from the global config at
//!   startup (`laravel-rust-notifications-0.4.0/src/mail.rs:232-262`); `mail::mailer(name)` only
//!   selects one of those (`mail.rs:123`, `mail/pending.rs:63`) and `Drivers::extend`
//!   (`mail/drivers.rs:81`) registers a driver factory by name, not a tenant mailer at runtime. So
//!   `mail::to(..).send(tenant_message(..))` goes out through the default mailer with the tenant's
//!   `From`. Only a caller-implemented [`MailSink`] binds sender and transport together.
//! * A status change is seen only once the application records it here. On a queue worker the
//!   tenant is also reloaded, and its live status checked, by `TenantJobRuntime::scope_for`.
//! * `TenantMailSettings::new` does not prove that the tenant owns the `From` domain (DNS or
//!   provider verification is the application's job).

use std::collections::HashMap;
use std::fmt;

use crate::scope::TenantScope;
use crate::secret::Secret;
use crate::tenant::{TenantId, TenantStatus};

mod error;
pub use error::MailError;
mod policy;
mod validate;
use validate::{clean, endpoint_ok, recipient_ok};

#[cfg(feature = "laravel")]
mod framework;
#[cfg(feature = "laravel")]
pub use framework::{tenant_mailer_config, tenant_message};
#[cfg(feature = "laravel")]
mod queue_job;
#[cfg(feature = "laravel")]
pub use queue_job::{TenantMailJob, TenantMailService, queue_tenant_mail};
mod queue;
pub use queue::{MailQueue, QueuedMailError, dispatch_mail, work_mail};
mod queued;
pub use queued::QueuedMail;

/// The tenant's own `From` address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sender {
    /// The address, such as `hello@tenant.example`.
    pub address: String,
    /// The display name, if any.
    pub name: Option<String>,
}

/// How a tenant's email leaves. There is no variant for the application's default mailer.
///
/// `Debug` prints the key as `[redacted]` and the endpoint as its scheme and host only, because a
/// provider token can ride in a URL's path or query.
#[derive(Clone, PartialEq, Eq)]
pub enum MailTransport {
    /// Writes to the application log and sends nothing.
    Log,
    /// Resend's HTTP API with the tenant's own key.
    Resend {
        /// The tenant's API key. A [`Secret`], so `Debug` never prints it.
        api_key: Secret,
        /// The API origin, or `None` for the provider's default.
        endpoint: Option<String>,
    },
}

impl fmt::Debug for MailTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Log => f.write_str("Log"),
            Self::Resend { api_key, endpoint } => f
                .debug_struct("Resend")
                .field("api_key", api_key)
                .field(
                    "endpoint",
                    &endpoint.as_deref().map(validate::redacted_origin),
                )
                .finish(),
        }
    }
}

/// One tenant's mail settings: its sender and its transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TenantMailSettings {
    sender: Sender,
    transport: MailTransport,
}

impl TenantMailSettings {
    /// Validates the sender and transport.
    pub fn new(sender: Sender, transport: MailTransport) -> Result<Self, MailError> {
        let address = sender.address.as_str();
        if !recipient_ok(address) {
            return Err(MailError::InvalidSender);
        }
        if !sender.name.as_deref().is_none_or(clean) {
            return Err(MailError::InvalidText);
        }
        if let MailTransport::Resend { api_key, endpoint } = &transport {
            if api_key.expose().is_empty() {
                return Err(MailError::EmptyApiKey);
            }
            if !endpoint.as_deref().is_none_or(endpoint_ok) {
                return Err(MailError::InvalidEndpoint);
            }
        }
        Ok(Self { sender, transport })
    }

    /// The tenant's sender.
    pub fn sender(&self) -> &Sender {
        &self.sender
    }

    /// The tenant's transport.
    pub fn transport(&self) -> &MailTransport {
        &self.transport
    }
}

/// A message to send, before a sender is chosen. It has no `from`: the tenant decides that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outgoing {
    /// Recipient addresses.
    pub to: Vec<String>,
    /// Subject line.
    pub subject: String,
    /// Plain-text body.
    pub text: String,
}

/// A message bound to one tenant's sender and transport, ready for a [`MailSink`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// The tenant it was resolved for.
    pub tenant: TenantId,
    /// The tenant's sender.
    pub sender: Sender,
    /// The tenant's transport.
    pub transport: MailTransport,
    /// The message.
    pub message: Outgoing,
}

/// Where a resolved message goes. The caller implements this; the crate provides no sink.
pub trait MailSink {
    /// Delivers the message with its own sender and transport.
    fn deliver(&self, mail: &Resolved) -> Result<(), String>;
}

/// The per-tenant settings, held by the crate and never copied into global configuration.
#[derive(Debug, Default)]
pub struct TenantMailers {
    settings: HashMap<TenantId, TenantMailSettings>,
    statuses: HashMap<TenantId, TenantStatus>,
}

impl TenantMailers {
    /// An empty set: every tenant fails closed until it has settings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets (or replaces) one tenant's settings. Other tenants are untouched, and the tenant's
    /// recorded status is kept.
    pub fn set(&mut self, tenant: TenantId, settings: TenantMailSettings) {
        self.settings.insert(tenant, settings);
    }

    /// Records a tenant's lifecycle status. Any status but `Active` refuses its mail with
    /// [`MailError::TenantNotServable`] until `Active` is recorded again.
    pub fn set_status(&mut self, tenant: TenantId, status: TenantStatus) {
        self.statuses.insert(tenant, status);
    }

    /// Binds `message` to the tenant's own sender and transport.
    pub fn resolve(&self, scope: &TenantScope, message: Outgoing) -> Result<Resolved, MailError> {
        self.bind(scope, None, message)
    }

    /// Like [`resolve`](Self::resolve), for a caller that names the `From` address. Refused with
    /// [`MailError::SenderMismatch`] unless `from` is the tenant's configured sender.
    pub fn resolve_from(
        &self,
        scope: &TenantScope,
        from: &str,
        message: Outgoing,
    ) -> Result<Resolved, MailError> {
        self.bind(scope, Some(from), message)
    }

    fn bind(
        &self,
        scope: &TenantScope,
        from: Option<&str>,
        message: Outgoing,
    ) -> Result<Resolved, MailError> {
        let tenant = scope.tenant_id();
        policy::check_status(&self.statuses, tenant)?;
        if message.to.is_empty()
            || !message.to.iter().all(|to| recipient_ok(to))
            || !clean(&message.subject)
        {
            return Err(MailError::InvalidMessage);
        }
        let s = self.settings.get(tenant).ok_or(MailError::NoSettings)?;
        if from.is_some_and(|from| !policy::sender_matches(&s.sender.address, from)) {
            return Err(MailError::SenderMismatch);
        }
        Ok(Resolved {
            tenant: tenant.clone(),
            sender: s.sender.clone(),
            transport: s.transport.clone(),
            message,
        })
    }

    /// Resolves and delivers. A sink failure becomes [`MailError::DeliveryFailed`]; the sink's own
    /// text is dropped because it may echo a credential.
    pub fn send_as<S: MailSink + ?Sized>(
        &self,
        scope: &TenantScope,
        message: Outgoing,
        sink: &S,
    ) -> Result<(), MailError> {
        deliver(sink, &self.resolve(scope, message)?)
    }

    /// Like [`send_as`](Self::send_as), for a caller that names the `From` address. Nothing
    /// reaches the sink unless `from` is the tenant's configured sender.
    pub fn send_from<S: MailSink + ?Sized>(
        &self,
        scope: &TenantScope,
        from: &str,
        message: Outgoing,
        sink: &S,
    ) -> Result<(), MailError> {
        deliver(sink, &self.resolve_from(scope, from, message)?)
    }
}

fn deliver<S: MailSink + ?Sized>(sink: &S, mail: &Resolved) -> Result<(), MailError> {
    sink.deliver(mail).map_err(|_| MailError::DeliveryFailed)
}

#[cfg(test)]
mod tests;
