//! The central-domain and token rules of boot.

use super::*;

const TOKEN: &str = "9f1c0b7a4e2d8c6035a1be74d90f2c8e6b3a517d0c9e4f28a7b6d5c30e1f4a92";

fn safe(host: &str) -> AdminSettings {
    AdminSettings {
        enabled: true,
        host: host.to_owned(),
        allow_ips: "203.0.113.0/24".to_owned(),
        token: TOKEN.parse().expect("infallible"),
        ..AdminSettings::default()
    }
}

fn domains(list: &[&str]) -> CentralDomains {
    CentralDomains::parse(list).expect("valid domains")
}

fn production(settings: &AdminSettings, central: &[&str]) -> Start {
    start(settings, Some("production"), true, &domains(central))
}

fn refused(start: Start, word: &str) {
    match start {
        Start::Refuse(reason) => {
            assert!(reason.contains(word), "{word}: {reason}");
            assert!(!reason.contains(TOKEN), "{reason}");
        }
        other => panic!("expected a refusal naming {word}, got {other:?}"),
    }
}

fn armed(start: Start) -> Armed {
    match start {
        Start::On(armed) => *armed,
        other => panic!("expected the console on, got {other:?}"),
    }
}

#[test]
fn off_needs_nothing() {
    let off = AdminSettings::default();
    assert!(matches!(production(&off, &[]), Start::Off));
}

#[test]
fn the_host_is_a_central_domain() {
    let both = ["app.example.com", "example.org"];
    let on = armed(production(&safe("App.Example.COM"), &both));
    assert_eq!(on.mount.host, "app.example.com");
    refused(
        production(&safe("app.example.com"), &[]),
        "with_central_domains",
    );
    for other in [
        "admin.example.com",
        "sub.app.example.com",
        "tenant.example.org",
    ] {
        refused(production(&safe(other), &both), "TENANCY_PRO_ADMIN_HOST");
    }
}

#[test]
fn an_unset_host_is_the_only_central_domain() {
    let one = armed(production(&safe(""), &["app.example.com"]));
    assert_eq!(one.mount.host, "app.example.com");
    let two = ["app.example.com", "example.org"];
    refused(production(&safe(""), &two), "TENANCY_PRO_ADMIN_HOST");
}

#[test]
fn an_unlisted_loopback_host_is_for_development_only() {
    let central = domains(&["app.example.com"]);
    let settings = safe("localhost");
    for env in ["local", "testing"] {
        armed(start(&settings, Some(env), true, &central));
    }
    refused(
        start(&settings, Some("production"), true, &central),
        "TENANCY_PRO_ADMIN_HOST",
    );
}

#[test]
fn a_token_is_required_also_on_loopback() {
    let mut settings = safe("localhost");
    settings.token = Default::default();
    let central = domains(&["localhost"]);
    refused(
        start(&settings, Some("local"), true, &central),
        "TENANCY_PRO_ADMIN_TOKEN is required",
    );
    settings.token = "changeme".parse().expect("infallible");
    refused(
        start(&settings, Some("local"), true, &central),
        "64 lowercase",
    );
    let on = armed(start(&safe("localhost"), Some("local"), true, &central));
    assert!(!format!("{on:?} {:?}", safe("localhost")).contains(TOKEN));
}
