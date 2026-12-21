//! ISO-MAIL-001 acceptance: tenant A sends only as A, a suspended tenant is refused, a sender that
//! does not match is refused, and no `Debug` or `Display` output carries a credential.

use std::cell::RefCell;
use std::collections::HashMap;

use super::{check_status, sender_matches};
use crate::mail::{
    MailError, MailSink, MailTransport, Outgoing, QueuedMail, Resolved, Sender, TenantMailSettings,
    TenantMailers,
};
use crate::scope::{TenantScope, scope_for_tests};
use crate::secret::Secret;
use crate::tenant::{TenantId, TenantStatus};

const KEY_A: &str = "re_key_a_secret";
const KEY_B: &str = "re_key_b_secret";

fn id(s: &str) -> TenantId {
    TenantId::new(s).unwrap()
}

fn sc(s: &str) -> TenantScope {
    scope_for_tests(s)
}

fn settings(from: &str, key: &str, endpoint: Option<&str>) -> TenantMailSettings {
    TenantMailSettings::new(
        Sender {
            address: from.into(),
            name: Some("Team".into()),
        },
        MailTransport::Resend {
            api_key: Secret::new(key),
            endpoint: endpoint.map(Into::into),
        },
    )
    .unwrap()
}

fn mailers() -> TenantMailers {
    let mut m = TenantMailers::new();
    m.set(id("a"), settings("hello@a.test", KEY_A, None));
    m.set(id("b"), settings("hello@b.test", KEY_B, None));
    m
}

fn mail() -> Outgoing {
    Outgoing {
        to: vec!["u@x.test".into()],
        subject: "Hi".into(),
        text: "Body".into(),
    }
}

#[derive(Default)]
struct Recorder(RefCell<Vec<Resolved>>);

impl MailSink for Recorder {
    fn deliver(&self, mail: &Resolved) -> Result<(), String> {
        self.0.borrow_mut().push(mail.clone());
        Ok(())
    }
}

fn key_of(mail: &Resolved) -> &str {
    match &mail.transport {
        MailTransport::Resend { api_key, .. } => api_key.expose(),
        MailTransport::Log => "",
    }
}

#[test]
fn tenant_a_sends_only_with_its_own_sender() {
    let m = mailers();
    let sink = Recorder::default();

    m.send_from(&sc("a"), "hello@a.test", mail(), &sink)
        .unwrap();
    m.send_as(&sc("a"), mail(), &sink).unwrap();

    let sent = sink.0.borrow();
    assert_eq!(sent.len(), 2);
    for mail in sent.iter() {
        assert_eq!(mail.tenant, id("a"));
        assert_eq!(mail.sender.address, "hello@a.test");
        assert_eq!(key_of(mail), KEY_A);
    }
    drop(sent);

    // A cannot borrow B's sender, and nothing reaches the sink when it tries.
    let err = m.send_from(&sc("a"), "hello@b.test", mail(), &Recorder::default());
    assert_eq!(err, Err(MailError::SenderMismatch));
    assert_eq!(sink.0.borrow().len(), 2);
}

#[test]
fn suspended_inactive_and_blocked_tenants_are_refused() {
    for status in [
        TenantStatus::Suspended,
        TenantStatus::Inactive,
        TenantStatus::Blocked,
    ] {
        let mut m = mailers();
        m.set_status(id("a"), status);
        let sink = Recorder::default();
        assert_eq!(
            m.send_as(&sc("a"), mail(), &sink),
            Err(MailError::TenantNotServable),
            "{status:?}"
        );
        assert_eq!(
            m.send_from(&sc("a"), "hello@a.test", mail(), &sink),
            Err(MailError::TenantNotServable)
        );
        assert_eq!(
            m.resolve(&sc("a"), mail()),
            Err(MailError::TenantNotServable)
        );
        // Queueing is refused too: nothing is stamped for a tenant that cannot send.
        assert_eq!(
            QueuedMail::new(&sc("a"), &m, mail()),
            Err(MailError::TenantNotServable)
        );
        assert!(sink.0.borrow().is_empty(), "{status:?}: nothing was sent");
        // Another tenant is unaffected.
        assert!(m.send_as(&sc("b"), mail(), &sink).is_ok());
    }
}

#[test]
fn replacing_settings_does_not_reactivate_a_suspended_tenant() {
    let mut m = mailers();
    m.set_status(id("a"), TenantStatus::Suspended);
    m.set(id("a"), settings("new@a.test", "re_key_a2", None));
    assert_eq!(
        m.resolve(&sc("a"), mail()),
        Err(MailError::TenantNotServable)
    );
    m.set_status(id("a"), TenantStatus::Active);
    assert_eq!(
        m.resolve(&sc("a"), mail()).unwrap().sender.address,
        "new@a.test"
    );
}

#[test]
fn a_sender_that_does_not_match_is_refused() {
    let m = mailers();
    let sink = Recorder::default();
    for bad in [
        "hello@b.test",
        "other@a.test",
        "Hello@a.test",
        "hello@a.test.evil",
        "hello@sub.a.test",
        "hello@a.test ",
        " hello@a.test",
        "hello@a.test\r\nBcc: x@y.test",
        "Team <hello@a.test>",
        "hello",
        "",
    ] {
        assert_eq!(
            m.send_from(&sc("a"), bad, mail(), &sink),
            Err(MailError::SenderMismatch),
            "{bad:?}"
        );
    }
    assert!(sink.0.borrow().is_empty(), "nothing reached the sink");
    // The domain is case-insensitive; the local part is not.
    assert!(m.send_from(&sc("a"), "hello@A.Test", mail(), &sink).is_ok());
    assert_eq!(sink.0.borrow()[0].sender.address, "hello@a.test");
}

#[test]
fn no_debug_or_display_output_contains_a_credential() {
    let mut m = mailers();
    let endpoint = "https://mail.a.test/v1?token=tok_endpoint_secret";
    m.set(id("a"), settings("hello@a.test", KEY_A, Some(endpoint)));
    let resolved = m.resolve(&sc("a"), mail()).unwrap();
    // Built by hand, so `TenantMailSettings::new` never checked it.
    let unchecked = MailTransport::Resend {
        api_key: Secret::new(KEY_B),
        endpoint: Some("http://user:pw_userinfo_secret@mail.b.test/p#frag_secret".into()),
    };
    let mut out = vec![
        format!("{m:?}"),
        format!("{m:#?}"),
        format!("{resolved:?}"),
        format!("{resolved:#?}"),
        format!("{:?}", resolved.transport),
        format!("{unchecked:?}"),
        format!("{unchecked:#?}"),
    ];
    for e in [
        MailError::DeliveryFailed,
        MailError::SenderMismatch,
        MailError::TenantNotServable,
        MailError::InvalidEndpoint,
        MailError::EmptyApiKey,
    ] {
        out.push(format!("{e} {e:?}"));
    }
    for text in &out {
        for secret in [
            KEY_A,
            KEY_B,
            "tok_endpoint_secret",
            "pw_userinfo_secret",
            "frag_secret",
        ] {
            assert!(!text.contains(secret), "leak of {secret}: {text}");
        }
    }
    // Positive controls: the host and the redaction markers are shown.
    assert!(out[2].contains("https://mail.a.test/[redacted]"));
    assert!(out[5].contains("http://mail.b.test/[redacted]"));
    assert!(out[5].contains("[redacted]"));
    assert!(format!("{m:?}").contains("hello@a.test"));
}

#[test]
fn sink_errors_are_redacted_on_the_sender_checked_path() {
    struct Failing;
    impl MailSink for Failing {
        fn deliver(&self, mail: &Resolved) -> Result<(), String> {
            Err(format!("provider rejected key {}", key_of(mail)))
        }
    }
    let err = mailers()
        .send_from(&sc("a"), "hello@a.test", mail(), &Failing)
        .unwrap_err();
    assert_eq!(err, MailError::DeliveryFailed);
    assert!(!format!("{err} {err:?}").contains(KEY_A));
}

#[test]
fn sender_matching_rules() {
    assert!(sender_matches("hello@a.test", "hello@a.test"));
    assert!(sender_matches("hello@a.test", "hello@A.TEST"));
    assert!(!sender_matches("hello@a.test", "HELLO@a.test"));
    assert!(!sender_matches("hello@a.test", "hello@b.test"));
    assert!(!sender_matches("hello@a.test", "hello"));
    assert!(!sender_matches("@a.test", "@a.test"));
    assert!(!sender_matches("hello@", "hello@"));
}

#[test]
fn unrecorded_or_active_status_passes_and_any_other_fails() {
    let mut statuses = HashMap::new();
    assert_eq!(check_status(&statuses, &id("a")), Ok(()));
    statuses.insert(id("a"), TenantStatus::Active);
    assert_eq!(check_status(&statuses, &id("a")), Ok(()));
    for status in [
        TenantStatus::Inactive,
        TenantStatus::Suspended,
        TenantStatus::Blocked,
    ] {
        statuses.insert(id("a"), status);
        assert_eq!(
            check_status(&statuses, &id("a")),
            Err(MailError::TenantNotServable)
        );
    }
}
