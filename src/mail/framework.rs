//! Framework glue for tenant mail. It builds values; it never registers or mutates the global
//! `mail` section.

use laravel::config::mail::{MailerConfig, Resend};
use laravel::mail::{Address, Message};

use super::{MailTransport, TenantMailSettings};

/// The tenant's sender as a framework [`Address`].
pub(super) fn address(settings: &TenantMailSettings) -> Address {
    let sender = settings.sender();
    let address = Address::new(sender.address.clone());
    match &sender.name {
        Some(name) => address.with_name(name.clone()),
        None => address,
    }
}

/// Sets the tenant's sender on `message` (`Message::from`,
/// `laravel-rust-notifications-0.4.0/src/mail/message.rs:120`), so the global `MAIL_FROM_ADDRESS`
/// is not used as the `From`.
///
/// This sets only `From`. It does not choose a transport: the framework has no per-tenant mailer,
/// so `mail::to(..).send(..)` still uses the default mailer's credentials (see the module limits
/// in `mail.rs`).
pub fn tenant_message(settings: &TenantMailSettings, message: Message) -> Message {
    message.from(address(settings))
}

/// A framework mailer config built from the tenant's transport (`Resend::new` and `endpoint` at
/// `laravel-rust-core-0.4.0/src/config/mail.rs:214,230`). The caller owns it. The only framework
/// way to use it is the global `Mail::add_mailer` (`config/mail.rs:115`) at boot, which this crate
/// never calls, so it cannot make a running tenant send through it. The key is exposed only here.
pub fn tenant_mailer_config(settings: &TenantMailSettings) -> MailerConfig {
    match settings.transport() {
        MailTransport::Log => MailerConfig::Log,
        MailTransport::Resend { api_key, endpoint } => {
            let resend = Resend::new(api_key.expose());
            MailerConfig::from(match endpoint {
                Some(e) => resend.endpoint(e.clone()),
                None => resend,
            })
        }
    }
}
