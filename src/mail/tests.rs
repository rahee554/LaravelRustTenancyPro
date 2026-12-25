use super::*;
use std::cell::RefCell;

fn id(s: &str) -> TenantId {
    TenantId::new(s).unwrap()
}

fn sc(s: &str) -> TenantScope {
    crate::scope::scope_for_tests(s)
}

fn settings(from: &str, key: &str) -> TenantMailSettings {
    TenantMailSettings::new(
        Sender {
            address: from.into(),
            name: Some("Team".into()),
        },
        MailTransport::Resend {
            api_key: Secret::new(key),
            endpoint: None,
        },
    )
    .unwrap()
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

#[test]
fn settings_debug_and_display_hide_the_key() {
    let s = settings("a@a.test", "re_super_secret_key");
    let debug = format!("{s:?}");
    assert!(debug.contains("[redacted]"));
    assert!(!debug.contains("re_super_secret_key"));
    let mut m = TenantMailers::default();
    m.set(id("a"), s.clone());
    let all = format!("{m:?} {:#?}", m.resolve(&sc("a"), mail()).unwrap());
    assert!(!all.contains("re_super_secret_key"));
    if let MailTransport::Resend { api_key, .. } = s.transport() {
        assert_eq!(format!("{api_key}"), "[redacted]");
        assert_eq!(format!("{api_key:?}"), "Secret(\"[redacted]\")");
    } else {
        panic!("expected resend");
    }
    assert!(!MailError::EmptyApiKey.to_string().contains("re_"));
}

#[test]
fn send_as_uses_only_that_tenants_sender_and_key() {
    let mut m = TenantMailers::new();
    m.set(id("a"), settings("hello@a.test", "key-a"));
    m.set(id("b"), settings("hello@b.test", "key-b"));
    let sink = Recorder::default();

    m.send_as(&sc("a"), mail(), &sink).unwrap();

    let sent = sink.0.borrow();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].tenant, id("a"));
    assert_eq!(sent[0].sender.address, "hello@a.test");
    match &sent[0].transport {
        MailTransport::Resend { api_key, .. } => assert_eq!(api_key.expose(), "key-a"),
        MailTransport::Log => panic!("wrong transport"),
    }
    drop(sent);

    // B is unaffected: it still resolves to its own sender and key.
    let b = m.resolve(&sc("b"), mail()).unwrap();
    assert_eq!(b.sender.address, "hello@b.test");
    assert!(
        matches!(&b.transport, MailTransport::Resend { api_key, .. } if api_key.expose() == "key-b")
    );
}

#[test]
fn changing_one_tenant_leaves_the_other_alone() {
    let mut m = TenantMailers::new();
    m.set(id("a"), settings("hello@a.test", "key-a"));
    m.set(id("b"), settings("hello@b.test", "key-b"));
    m.set(id("a"), settings("new@a.test", "key-a2"));
    assert_eq!(
        m.resolve(&sc("b"), mail()).unwrap().sender.address,
        "hello@b.test"
    );
    assert_eq!(
        m.resolve(&sc("a"), mail()).unwrap().sender.address,
        "new@a.test"
    );
}

#[test]
fn tenant_without_settings_fails_closed_and_sends_nothing() {
    let mut m = TenantMailers::new();
    m.set(id("a"), settings("hello@a.test", "key-a"));
    let sink = Recorder::default();
    let err = m.send_as(&sc("c"), mail(), &sink).unwrap_err();
    assert_eq!(err, MailError::NoSettings);
    assert!(sink.0.borrow().is_empty());
}

#[test]
fn comma_list_sender_is_refused() {
    let s = Sender {
        address: "a@x.com,b@evil.com".into(),
        name: None,
    };
    assert_eq!(
        TenantMailSettings::new(s, MailTransport::Log).unwrap_err(),
        MailError::InvalidSender
    );
}

#[test]
fn invalid_settings_are_refused() {
    let log = || MailTransport::Log;
    let s = |a: &str| Sender {
        address: a.into(),
        name: None,
    };
    assert_eq!(
        TenantMailSettings::new(s(""), log()).unwrap_err(),
        MailError::InvalidSender
    );
    assert_eq!(
        TenantMailSettings::new(s("nope"), log()).unwrap_err(),
        MailError::InvalidSender
    );
    assert_eq!(
        TenantMailSettings::new(s("a@b\r\nBcc: x"), log()).unwrap_err(),
        MailError::InvalidSender
    );
    let bad_name = Sender {
        address: "a@b.test".into(),
        name: Some("x\ny".into()),
    };
    assert_eq!(
        TenantMailSettings::new(bad_name, log()).unwrap_err(),
        MailError::InvalidText
    );
    let empty = MailTransport::Resend {
        api_key: Secret::new(""),
        endpoint: None,
    };
    assert_eq!(
        TenantMailSettings::new(s("a@b.test"), empty).unwrap_err(),
        MailError::EmptyApiKey
    );
}

#[test]
fn endpoint_must_be_https_without_userinfo() {
    let with = |e: &str| {
        TenantMailSettings::new(
            Sender {
                address: "a@a.test".into(),
                name: None,
            },
            MailTransport::Resend {
                api_key: Secret::new("k"),
                endpoint: Some(e.into()),
            },
        )
    };
    assert!(with("https://mail.a.test").is_ok());
    assert!(with("https://mail.a.test:8443/v1?x=1").is_ok());
    for bad in [
        "http://mail.a.test",
        "https://user:pass@mail.a.test",
        "https://user@mail.a.test/",
        "https://mail.a.test\\@evil.test",
        "https://",
        "https:///path",
        "mail.a.test",
        "https://mail.a.test/\n",
    ] {
        assert_eq!(with(bad).unwrap_err(), MailError::InvalidEndpoint, "{bad}");
    }
    let text = MailError::InvalidEndpoint.to_string();
    assert!(!text.contains("pass") && !text.contains("mail.a.test"));
}

#[test]
fn failing_sink_returns_its_error_and_leaves_state_unchanged() {
    struct Failing;
    impl MailSink for Failing {
        fn deliver(&self, _: &Resolved) -> Result<(), String> {
            Err("provider down key-a".into())
        }
    }
    let mut m = TenantMailers::new();
    m.set(id("a"), settings("hello@a.test", "key-a"));
    let before = format!("{m:?}");
    let err = m.send_as(&sc("a"), mail(), &Failing).unwrap_err();
    assert_eq!(err, MailError::DeliveryFailed);
    assert!(!err.to_string().contains("key-a"));
    assert_eq!(format!("{m:?}"), before);
    assert_eq!(
        m.resolve(&sc("a"), mail()).unwrap().sender.address,
        "hello@a.test"
    );
}

#[cfg(feature = "laravel")]
mod framework {
    use super::*;
    use laravel::config::mail::{Mail, MailerConfig};

    // The crate has no global write path: `framework.rs` only builds values. The real evidence is
    // that it never calls `add_mailer` (the framework's only way to register a mailer), checked
    // here against its source. The framework exposes no accessor for the live global mailer.
    #[test]
    fn framework_glue_never_registers_a_mailer() {
        let src = include_str!("framework.rs");
        assert!(!src.contains(".add_mailer("));
        assert!(!src.contains("Mail::default") && !src.contains("from_env"));
    }

    #[test]
    fn resend_config_carries_the_tenants_key_and_endpoint() {
        let s = TenantMailSettings::new(
            Sender {
                address: "hello@a.test".into(),
                name: None,
            },
            MailTransport::Resend {
                api_key: Secret::new("key-a"),
                endpoint: Some("https://proxy.a.test".into()),
            },
        )
        .unwrap();
        let MailerConfig::Resend(r) = tenant_mailer_config(&s) else {
            panic!("expected resend");
        };
        assert_eq!(r.key, "key-a");
        assert_eq!(r.endpoint, "https://proxy.a.test");
        assert!(!format!("{r:?}").contains("key-a"));

        let default = tenant_mailer_config(&settings("hello@a.test", "key-b"));
        let MailerConfig::Resend(d) = default else {
            panic!("expected resend");
        };
        assert_eq!(d.key, "key-b");
        assert_eq!(d.endpoint, "https://api.resend.com");
    }

    #[test]
    fn log_transport_builds_the_log_mailer() {
        let s = TenantMailSettings::new(
            Sender {
                address: "hello@a.test".into(),
                name: None,
            },
            MailTransport::Log,
        )
        .unwrap();
        assert!(matches!(tenant_mailer_config(&s), MailerConfig::Log));
    }

    // `Message` has no public `from` getter, so this checks the `Address` that `tenant_message`
    // passes to `Message::from` (it is built by the same `address` function).
    #[test]
    fn sender_address_is_the_tenants_and_not_the_global_default() {
        let global = Mail::default().from;
        let a = crate::mail::framework::address(&settings("hello@a.test", "key-a"));
        let b = crate::mail::framework::address(&settings("hello@b.test", "key-b"));
        assert_eq!(a.email(), "hello@a.test");
        assert_eq!(a.name(), Some("Team"));
        assert_eq!(b.email(), "hello@b.test");
        assert_ne!(a.email(), global.email());
        assert_ne!(b.email(), global.email());
        let _ = tenant_message(
            &settings("hello@a.test", "key-a"),
            laravel::mail::Message::new().subject("Hi").text("x"),
        );
    }
}

#[test]
fn recipients_and_subject_cannot_inject_headers_or_extra_recipients() {
    let mut m = TenantMailers::new();
    m.set(id("a"), settings("hello@a.test", "key-a"));
    let sink = Recorder::default();
    let with = |to: &str, subject: &str| Outgoing {
        to: vec![to.into()],
        subject: subject.into(),
        text: "Body".into(),
    };
    for bad in [
        with("u@x.test\r\nBcc: evil@x.test", "Hi"),
        with("u@x.test", "Hi\r\nBcc: evil@x.test"),
        with("u@x.test, v@x.test", "Hi"),
        with("<u@x.test>", "Hi"),
        with("u@@x.test", "Hi"),
        with("no-at-sign", "Hi"),
        with("@x.test", "Hi"),
        with("u@", "Hi"),
        Outgoing {
            to: vec![],
            ..mail()
        },
    ] {
        let err = m.send_as(&sc("a"), bad, &sink).unwrap_err();
        assert_eq!(err, MailError::InvalidMessage);
    }
    assert!(sink.0.borrow().is_empty(), "nothing reached the sink");
    assert!(m.send_as(&sc("a"), mail(), &sink).is_ok());
}

#[test]
fn private_and_loopback_endpoints_are_refused() {
    let with = |endpoint: &str| {
        TenantMailSettings::new(
            Sender {
                address: "a@a.test".into(),
                name: None,
            },
            MailTransport::Resend {
                api_key: Secret::new("k"),
                endpoint: Some(endpoint.into()),
            },
        )
    };
    for bad in [
        "https://localhost",
        "https://LOCALHOST:8443/x",
        "https://app.localhost",
        "https://127.0.0.1",
        "https://10.0.0.5/v1",
        "https://192.168.1.1",
        "https://172.16.0.1",
        "https://169.254.169.254/latest/meta-data",
        "https://0.0.0.0",
        "https://[::1]:443",
        "https://[fd00::1]",
        "https://[fe80::1]",
        "https://[::ffff:127.0.0.1]",
        "https://2130706433",
        "https://0x7f000001",
        "https://db.internal",
        "https://printer.local",
    ] {
        assert_eq!(with(bad).unwrap_err(), MailError::InvalidEndpoint, "{bad}");
    }
    assert!(with("https://api.resend.com").is_ok());
    assert!(with("https://8.8.8.8/x").is_ok());
}
