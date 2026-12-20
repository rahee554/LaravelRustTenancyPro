//! Tenant-specific mail configuration without global mutation (ISO-MAIL-001).
//!
//! The framework registers its mailers once, at boot, in the global `mail` config section
//! (`laravel-rust-core-0.3.0/src/config/mail.rs:44-59`), and has no API to add a mailer or a
//! transport for one request. So this crate keeps a descriptor per tenant ([`TenantMailSettings`]),
//! resolves it with [`TenantMailers::resolve`] and never writes the global section. Sending goes
//! through a [`MailSink`], a seam the caller implements. This crate ships no transport and sends
//! nothing itself; the `laravel` feature only builds framework `MailerConfig` and `Message` values
//! (`tenant_mailer_config`, `tenant_message`) from a tenant's settings for the caller's sink to use.
//! A tenant with no settings cannot send: there is no fallback to the application's default
//! mailer or sender.
//!
//! # Limits (not enforced here)
//!
//! * No per-tenant framework transport exists. Mailers are built once from the global config at
//!   startup (`laravel-rust-notifications-0.3.0/src/mail.rs:232-262`); `mail::mailer(name)` only
//!   selects one of those (`mail.rs:123`, `mail/pending.rs:63`) and `Drivers::extend`
//!   (`mail/drivers.rs:81`) registers a driver factory by name, not a tenant mailer at runtime. So
//!   `mail::to(..).send(tenant_message(..))` goes out through the default mailer with the tenant's
//!   `From`. Only a caller-implemented [`MailSink`] binds sender and transport together.
//! * [`TenantMailers::resolve`] and [`TenantMailers::send_as`] take a [`TenantScope`], which exists only for an active
//!   resolved tenant, so they cannot name a tenant by bare id. `TenantMailSettings::new` does not
//!   verify that the `From` domain belongs to the tenant (ADR-0004 status and verified-sender checks are not done yet).

use std::collections::HashMap;
use std::fmt;

use crate::scope::TenantScope;
use crate::secret::Secret;
use crate::tenant::TenantId;

#[cfg(feature = "laravel")]
mod framework;
#[cfg(feature = "laravel")]
pub use framework::{tenant_mailer_config, tenant_message};

/// The tenant's own `From` address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sender {
    /// The address, such as `hello@tenant.example`.
    pub address: String,
    /// The display name, if any.
    pub name: Option<String>,
}

/// How a tenant's email leaves. There is no variant for the application's default mailer.
#[derive(Clone, Debug, PartialEq, Eq)]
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

/// Why mail settings were refused, or a send could not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailError {
    /// The sender address is empty, has no `@`, or has a control character.
    InvalidSender,
    /// The display name has a control character.
    InvalidText,
    /// The endpoint is not an `https://` URL with a host, or it carries userinfo or a control
    /// character. The value is never echoed.
    InvalidEndpoint,
    /// The Resend API key is empty.
    EmptyApiKey,
    /// The tenant has no mail settings. The default mailer is never used instead.
    NoSettings,
    /// The sink failed. Its own error text is dropped so it cannot leak a credential.
    DeliveryFailed,
}

impl fmt::Display for MailError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidSender => "tenant mail sender address is invalid",
            Self::InvalidText => "tenant mail text has a control character",
            Self::InvalidEndpoint => {
                "tenant mail endpoint must be an https URL without credentials"
            }
            Self::EmptyApiKey => "tenant mail API key is empty",
            Self::NoSettings => "tenant has no mail settings",
            Self::DeliveryFailed => "tenant mail delivery failed",
        })
    }
}

impl std::error::Error for MailError {}

/// One tenant's mail settings: its sender and its transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TenantMailSettings {
    sender: Sender,
    transport: MailTransport,
}

fn clean(text: &str) -> bool {
    !text.chars().any(|c| c.is_control())
}

/// An `https://` URL with a non-empty host and no userinfo (`user:pass@`) in the authority.
fn endpoint_ok(endpoint: &str) -> bool {
    let Some(rest) = endpoint.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    clean(endpoint)
        && !authority.is_empty()
        && !authority.contains(['@', '\\'])
        && !authority.starts_with(':')
}

impl TenantMailSettings {
    /// Validates the sender and transport.
    pub fn new(sender: Sender, transport: MailTransport) -> Result<Self, MailError> {
        let address = sender.address.as_str();
        if address.is_empty() || !address.contains('@') || !clean(address) {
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
}

impl TenantMailers {
    /// An empty set: every tenant fails closed until it has settings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets (or replaces) one tenant's settings. Other tenants are untouched.
    pub fn set(&mut self, tenant: TenantId, settings: TenantMailSettings) {
        self.settings.insert(tenant, settings);
    }

    /// Binds `message` to the tenant's own sender and transport.
    pub fn resolve(&self, scope: &TenantScope, message: Outgoing) -> Result<Resolved, MailError> {
        let tenant = scope.tenant_id();
        let s = self.settings.get(tenant).ok_or(MailError::NoSettings)?;
        Ok(Resolved {
            tenant: tenant.clone(),
            sender: s.sender.clone(),
            transport: s.transport.clone(),
            message,
        })
    }

    /// Resolves and delivers. A sink failure becomes [`MailError::DeliveryFailed`]; the sink's own
    /// text is dropped because it may echo a credential.
    pub fn send_as<S: MailSink>(
        &self,
        scope: &TenantScope,
        message: Outgoing,
        sink: &S,
    ) -> Result<(), MailError> {
        let resolved = self.resolve(scope, message)?;
        sink.deliver(&resolved)
            .map_err(|_| MailError::DeliveryFailed)
    }
}

#[cfg(test)]
mod tests;
