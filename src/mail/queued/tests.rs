use std::cell::RefCell;

use super::*;
use crate::mail::{MailTransport, Sender, TenantMailSettings};
use crate::scope::scope_for_tests as sc;
use crate::secret::Secret;

fn settings(from: &str) -> TenantMailSettings {
    TenantMailSettings::new(
        Sender {
            address: from.into(),
            name: None,
        },
        MailTransport::Resend {
            api_key: Secret::new("re_queued_secret"),
            endpoint: None,
        },
    )
    .unwrap()
}

fn mailers() -> TenantMailers {
    let mut m = TenantMailers::new();
    m.set(TenantId::new("a").unwrap(), settings("a@a.test"));
    m.set(TenantId::new("b").unwrap(), settings("b@b.test"));
    m
}

fn msg() -> Outgoing {
    Outgoing {
        to: vec!["u@x.test".into()],
        subject: "Hi".into(),
        text: "Body".into(),
    }
}

#[derive(Default)]
struct Recorder(RefCell<Vec<(String, String)>>);

impl MailSink for Recorder {
    fn deliver(&self, mail: &crate::mail::Resolved) -> Result<(), String> {
        self.0
            .borrow_mut()
            .push((mail.tenant.to_string(), mail.sender.address.clone()));
        Ok(())
    }
}

#[test]
fn queued_mail_is_stamped_and_named_for_its_tenant_and_holds_no_secret() {
    let q = QueuedMail::new(&sc("a"), &mailers(), msg()).unwrap();
    assert_eq!(q.tenant().as_str(), "a");
    assert_eq!(q.queue_name(), "tenant-a");
    let text = format!("{q:?}");
    assert!(!text.contains("re_queued_secret"));
}

#[test]
fn enqueue_fails_closed_without_settings_or_with_a_bad_message() {
    let none = TenantMailers::new();
    assert_eq!(
        QueuedMail::new(&sc("a"), &none, msg()),
        Err(MailError::NoSettings)
    );
    let mut bad = msg();
    bad.subject = "x\r\nBcc: e@e.test".into();
    assert_eq!(
        QueuedMail::new(&sc("a"), &mailers(), bad),
        Err(MailError::InvalidMessage)
    );
}

#[test]
fn worker_delivers_with_the_stamped_tenants_sender_only() {
    let q = QueuedMail::new(&sc("a"), &mailers(), msg()).unwrap();
    let sink = Recorder::default();
    q.deliver(&sc("a"), "tenant-a", &mailers(), &sink).unwrap();
    q.deliver(&sc("a"), "default", &mailers(), &sink).unwrap();
    let sent = sink.0.borrow();
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|(t, f)| t == "a" && f == "a@a.test"));
}

#[test]
fn worker_refuses_another_tenant_or_another_tenants_queue() {
    let q = QueuedMail::new(&sc("a"), &mailers(), msg()).unwrap();
    let sink = Recorder::default();
    assert_eq!(
        q.deliver(&sc("b"), "tenant-b", &mailers(), &sink),
        Err(MailError::TenantMismatch)
    );
    assert_eq!(
        q.deliver(&sc("a"), "tenant-b", &mailers(), &sink),
        Err(MailError::TenantMismatch)
    );
    assert!(sink.0.borrow().is_empty());
}

#[test]
fn worker_fails_closed_when_settings_were_removed_after_enqueue() {
    let q = QueuedMail::new(&sc("a"), &mailers(), msg()).unwrap();
    let sink = Recorder::default();
    assert_eq!(
        q.deliver(&sc("a"), "tenant-a", &TenantMailers::new(), &sink),
        Err(MailError::NoSettings)
    );
    assert!(sink.0.borrow().is_empty());
}

#[test]
fn from_parts_refuses_missing_or_malformed_tenant_text() {
    for raw in ["", "A/../b", " "] {
        assert_eq!(
            QueuedMail::from_parts(raw, msg()),
            Err(MailError::TenantMismatch),
            "{raw:?}"
        );
    }
    assert!(QueuedMail::from_parts("a", msg()).is_ok());
}
