//! Tenant mail. Each tenant sends with its own sender and transport credentials. A tenant without
//! settings gets an error, never another tenant's mailer, and no output shows an API key.

use std::cell::RefCell;

use laravel_rust_tenancy_pro::mail::{
    MailError, MailSink, MailTransport, Outgoing, Resolved, Sender, TenantMailSettings,
    TenantMailers,
};
use laravel_rust_tenancy_pro::{Secret, TenantId};

use super::support::{
    ACME, DB_PASSWORD_ACME, GLOBEX, MAIL_KEY_ACME, MAIL_KEY_GLOBEX, active_context, contains_any,
    scope_of,
};

#[derive(Default)]
struct Capture(RefCell<Vec<Resolved>>);

impl MailSink for Capture {
    fn deliver(&self, mail: &Resolved) -> Result<(), String> {
        self.0.borrow_mut().push(mail.clone());
        Ok(())
    }
}

fn settings(name: &str, key: &str) -> TenantMailSettings {
    TenantMailSettings::new(
        Sender {
            address: format!("{name}@example.com"),
            name: Some(name.to_owned()),
        },
        MailTransport::Resend {
            api_key: Secret::new(key),
            endpoint: None,
        },
    )
    .expect("settings")
}

fn mailers() -> TenantMailers {
    let mut mailers = TenantMailers::new();
    mailers.set(
        TenantId::new(ACME).unwrap(),
        settings("billing-acme", MAIL_KEY_ACME),
    );
    mailers.set(
        TenantId::new(GLOBEX).unwrap(),
        settings("billing-globex", MAIL_KEY_GLOBEX),
    );
    mailers
}

fn to(address: &str) -> Outgoing {
    Outgoing {
        to: vec![address.to_owned()],
        subject: "Invoice".to_owned(),
        text: "Your invoice is attached.".to_owned(),
    }
}

#[test]
fn each_tenant_sends_with_its_own_sender_and_credentials() {
    let mailers = mailers();
    let sink = Capture::default();
    let acme = active_context(ACME);
    let globex = active_context(GLOBEX);

    mailers
        .send_as(&scope_of(&acme), to("customer@example.net"), &sink)
        .expect("positive: acme sends");
    mailers
        .send_as(&scope_of(&globex), to("customer@example.org"), &sink)
        .expect("positive: globex sends");

    let sent = sink.0.borrow();
    assert_eq!(sent[0].tenant.as_str(), ACME);
    assert_eq!(sent[0].sender.address, "billing-acme@example.com");
    assert!(
        matches!(&sent[0].transport, MailTransport::Resend { api_key, .. } if api_key.expose() == MAIL_KEY_ACME)
    );
    assert_eq!(sent[1].tenant.as_str(), GLOBEX);
    assert!(
        matches!(&sent[1].transport, MailTransport::Resend { api_key, .. } if api_key.expose() == MAIL_KEY_GLOBEX),
        "leak: globex did not send with its own key"
    );
    assert!(
        !matches!(&sent[1].transport, MailTransport::Resend { api_key, .. } if api_key.expose() == MAIL_KEY_ACME),
        "leak: globex sent with acme's key"
    );
}

#[test]
fn tenant_without_settings_never_borrows_another_tenants_mailer() {
    let mut positive = TenantMailers::new();
    positive.set(
        TenantId::new(ACME).unwrap(),
        settings("billing-acme", MAIL_KEY_ACME),
    );
    assert!(
        positive
            .resolve(&scope_of(&active_context(ACME)), to("a@example.net"))
            .is_ok(),
        "positive control"
    );
    let mut only_acme = TenantMailers::new();
    only_acme.set(
        TenantId::new(ACME).unwrap(),
        settings("billing-acme", MAIL_KEY_ACME),
    );
    let sink = Capture::default();
    let globex = active_context(GLOBEX);
    let refused = only_acme.send_as(&scope_of(&globex), to("x@example.org"), &sink);
    assert_eq!(
        refused,
        Err(MailError::NoSettings),
        "leak: globex fell back to acme's mailer"
    );
    assert!(sink.0.borrow().is_empty(), "nothing was delivered");
}

#[test]
fn api_keys_never_appear_in_debug_output() {
    assert!(
        format!("{:?}", mailers()).contains("billing-acme"),
        "positive control: sender is shown"
    );
    let mailers = mailers();
    let resolved = mailers
        .resolve(&scope_of(&active_context(ACME)), to("a@example.net"))
        .unwrap();
    let outputs = [
        format!("{mailers:?}"),
        format!("{resolved:?}"),
        format!("{:?}", resolved.transport),
    ];
    for out in &outputs {
        assert!(
            !contains_any(out, &[MAIL_KEY_ACME, MAIL_KEY_GLOBEX, DB_PASSWORD_ACME]),
            "leak: an API key in Debug output: {out}"
        );
    }
}

#[test]
fn endpoint_cannot_point_at_credentials_or_private_hosts() {
    let sender = || Sender {
        address: "billing@example.com".to_owned(),
        name: None,
    };
    let with = |endpoint: &str| {
        TenantMailSettings::new(
            sender(),
            MailTransport::Resend {
                api_key: Secret::new("k"),
                endpoint: Some(endpoint.to_owned()),
            },
        )
    };
    assert!(
        with("https://api.example.com/v1").is_ok(),
        "positive: public https endpoint"
    );
    for bad in [
        "https://user:pw@evil.example",
        "http://api.example.com",
        "https://localhost/x",
        "https://127.0.0.1/x",
        "https://10.0.0.5/x",
        "https://metadata.internal/x",
    ] {
        assert_eq!(
            with(bad).unwrap_err(),
            MailError::InvalidEndpoint,
            "endpoint {bad} must be refused"
        );
    }
}

#[test]
fn recipients_cannot_smuggle_extra_addresses() {
    assert!(
        mailers()
            .resolve(&scope_of(&active_context(ACME)), to("customer@example.net"))
            .is_ok(),
        "positive control"
    );
    let mailers = mailers();
    let scope = scope_of(&active_context(ACME));
    for bad in [
        "victim@example.net, other@example.net",
        "a@b.c>",
        "",
        "no-at-sign",
    ] {
        assert_eq!(
            mailers.resolve(&scope, to(bad)).unwrap_err(),
            MailError::InvalidMessage,
            "recipient {bad:?} must be refused"
        );
    }
}
