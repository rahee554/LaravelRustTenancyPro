//! `TenantMailers` with an in-memory outbox, so no mail ever leaves the process: the tenant's own
//! sender is used, another tenant's sender is refused, and a tenant without mail settings is
//! refused instead of borrowing a sender.

use std::sync::Mutex;

use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use crate::central_console::state::{lock, marker};
use crate::central_console::stats::Checks;
use crate::mail::{
    MailError, MailSink, MailTransport, Outgoing, Resolved, Sender, TenantMailSettings,
    TenantMailers,
};

/// Keeps what would have been delivered.
#[derive(Default)]
struct Outbox(Mutex<Vec<Resolved>>);

impl MailSink for Outbox {
    fn deliver(&self, mail: &Resolved) -> Result<(), String> {
        lock(&self.0).push(mail.clone());
        Ok(())
    }
}

fn message(to: &str, subject: &str) -> Outgoing {
    Outgoing {
        to: vec![to.to_owned()],
        subject: subject.to_owned(),
        text: "Tenancy console probe".to_owned(),
    }
}

/// `POST /probe/mail`.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = Probe::of(&request)?;
    let (id, scope) = (probe.id.as_str(), &probe.scope);
    let mut checks = Checks::default();
    let (outbox, subject) = (Outbox::default(), marker(id));
    let to = format!("user@{id}.test");

    let none = TenantMailers::new().send_as(scope, message(&to, &subject), &outbox);
    checks.add(
        "no_settings_refused",
        matches!(none, Err(MailError::NoSettings)) && lock(&outbox.0).is_empty(),
        "without settings nothing is sent and no other sender is used",
    );

    let own = format!("noreply@{id}.test");
    let sender = Sender {
        address: own.clone(),
        name: Some(format!("{id} mailer")),
    };
    let settings = TenantMailSettings::new(sender, MailTransport::Log)
        .map_err(|e| laravel::Error::msg(e.to_string()))?;
    let mut mailers = TenantMailers::new();
    mailers.set(scope.tenant_id().clone(), settings);
    let sent = mailers.send_as(scope, message(&to, &subject), &outbox);
    let delivered = lock(&outbox.0).clone();
    let mail = delivered.first();
    checks.add(
        "sent",
        sent.is_ok() && delivered.len() == 1,
        format!("{} in the outbox", delivered.len()),
    );
    checks.add(
        "own_sender",
        mail.is_some_and(|m| m.tenant.as_str() == id && m.sender.address == own),
        mail.map_or_else(
            || "nothing sent".to_owned(),
            |m| format!("from {}", m.sender.address),
        ),
    );
    let spoofed = mailers.send_from(
        scope,
        "noreply@another-tenant.test",
        message(&to, &subject),
        &outbox,
    );
    checks.add(
        "other_sender_refused",
        matches!(spoofed, Err(MailError::SenderMismatch)),
        "sending as another tenant's address",
    );
    let bad = mailers.send_as(scope, message("not-an-address", &subject), &outbox);
    checks.add(
        "bad_recipient_refused",
        matches!(bad, Err(MailError::InvalidMessage)),
        "a recipient that is no address",
    );
    Ok(probe.answer(checks, json!({})))
}
