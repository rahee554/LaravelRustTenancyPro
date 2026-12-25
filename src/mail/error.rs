//! Why tenant mail was refused. No variant carries a value, so no error text can echo an address,
//! an endpoint or a credential.

use std::fmt;

/// Why mail settings were refused, or a send could not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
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
    /// A recipient or the subject has a control character (header injection), or there is no
    /// recipient, or a recipient is not a plain `local@domain` address. The value is never echoed.
    InvalidMessage,
    /// A queued mail carries no valid tenant stamp, or the stamp, the worker's tenant and the queue
    /// name do not agree. The mail is not sent.
    TenantMismatch,
    /// The tenant's recorded status is not `Active` (it is inactive, suspended or blocked), so it
    /// sends nothing (ADR-0004). The status is not echoed.
    TenantNotServable,
    /// The requested `From` address is not the tenant's configured sender. The address is not
    /// echoed.
    SenderMismatch,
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
            Self::InvalidMessage => "tenant mail recipient or subject is invalid",
            Self::TenantMismatch => "queued tenant mail does not belong to this tenant",
            Self::TenantNotServable => "tenant is not active and cannot send mail",
            Self::SenderMismatch => "requested sender is not the tenant's configured sender",
        })
    }
}

impl std::error::Error for MailError {}
