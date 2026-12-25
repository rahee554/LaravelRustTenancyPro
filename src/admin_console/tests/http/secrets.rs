//! Headers, the cookie, and that no secret reaches a response, a log line or the audit table.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use laravel::testing::{MakesConsoleRequests, TestResponse};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

use super::{BASE, COOKIE, ON, Site};
use crate::admin_console::settings::AdminSettings;
use crate::admin_console::tests::{TOKEN, admin, central};

/// Collects every field of every log event of this thread: everything, and apart from it the
/// console's own events. The framework's request log holds the path, and so a link's selector.
#[derive(Clone, Default)]
pub(super) struct Log(pub(super) Arc<Mutex<String>>, Arc<Mutex<String>>);

impl Visit for Log {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let mut text = self.0.lock().expect("not poisoned");
        let _ = writeln!(text, "{}={value:?}", field.name());
    }
}

impl Subscriber for Log {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &Attributes<'_>) -> Id {
        span.record(&mut self.clone());
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, values: &Record<'_>) {
        values.record(&mut self.clone());
    }
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        event.record(&mut self.clone());
        let target = event.metadata().target();
        if target.starts_with("laravel_rust_tenancy_pro") || target.starts_with("tenancy_pro::") {
            let mut own = Log(self.1.clone(), Arc::default());
            event.record(&mut own);
        }
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

fn assert_headers(response: &TestResponse) {
    let expected = [
        ("cache-control", "no-store"),
        ("referrer-policy", "same-origin"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-resource-policy", "same-origin"),
        ("strict-transport-security", "max-age=31536000"),
    ];
    for (name, value) in expected {
        assert_eq!(response.header(name), Some(value), "{name}");
    }
    let policy = response
        .header("content-security-policy")
        .expect("a policy");
    for part in [
        "default-src 'none'",
        "script-src 'self'",
        "frame-ancestors 'none'",
    ] {
        assert!(policy.contains(part), "{part}: {policy}");
    }
    assert!(!policy.contains("unsafe"), "{policy}");
}

#[laravel::test]
async fn headers_on_every_response() {
    let site = Site::new().await;
    let (selector, key) = site.link().await;
    let url = format!("{BASE}/sign-in/{selector}");
    for asset in ["", "/app.css", "/app.js"] {
        assert_headers(&site.get(&format!("{url}{asset}"), None).await);
    }
    assert_headers(&site.submit(&selector, &key, site.wrong_code()).await);
    let signed = site.submit(&selector, &key, &site.code()).await;
    assert_headers(&signed);
    let cookie = signed.cookie(COOKIE).expect("a cookie");
    assert_headers(&site.get(&format!("{BASE}/tenants"), Some(&cookie)).await);
    let refused = site
        .post(&format!("{BASE}/sign-out"), &[], Some(&cookie))
        .await;
    assert_eq!(refused.status().as_u16(), 403);
    assert_headers(&refused);
}

#[laravel::test]
async fn cookie_header_is_exact() {
    let site = Site::new().await;
    let (selector, key) = site.link().await;
    let response = site.submit(&selector, &key, &site.code()).await;
    let cookie = response.header("set-cookie").expect("a cookie");
    let id = response.cookie(COOKIE).expect("a value");
    assert_eq!(id.len(), 48);
    assert_eq!(
        cookie,
        format!("__Host-tenancy_admin={id}; Path=/; Secure; HttpOnly; SameSite=Strict")
    );
}

#[laravel::test]
async fn no_secret_reaches_a_response_a_log_or_the_audit_table() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let site = Site::new().await;
    let (selector, key) = site.link().await;
    let code = site.code();
    let wrong = site.submit_with(&selector, &key, &code, "").await;
    let signed = site.submit(&selector, &key, &code).await;
    let cookie = signed.cookie(COOKIE).expect("a cookie");
    let csrf = site.token(&cookie).await;
    let page = site.get(&format!("{BASE}/tenants"), Some(&cookie)).await;
    let used = site.submit(&selector, &key, &code).await;
    let mut outputs = vec![wrong.text(), signed.text(), page.text(), used.text()];
    for command in [
        "tenancy:admin-sessions",
        "tenancy:admin-operator --list",
        "tenancy:admin-link alice",
    ] {
        let run = site.app.command(command).await;
        run.assert_successful();
        outputs.push(run.output().to_owned());
    }
    let audit = site
        .app
        .scope(async || {
            central()
                .table("tenancy_admin_audit")
                .select(["actor", "ip", "action", "target", "detail"])
                .get::<(String, String, String, String, String)>()
                .await
                .expect("reads")
        })
        .await;
    let audit = format!("{audit:?}");
    let logged = log.0.lock().expect("not poisoned").clone();
    assert!(logged.contains("admin console"), "the log is captured");
    let settings = site
        .app
        .scope(async || format!("{:?}", laravel::config().section::<AdminSettings>()))
        .await;
    let provider = admin();
    outputs.extend([
        settings,
        format!("{provider:?}"),
        audit.clone(),
        logged.clone(),
    ]);
    let secret = site.secret.expose();
    for output in &outputs {
        assert!(!output.contains(TOKEN), "{output}");
        assert!(!output.contains(secret), "{output}");
    }
    // The link command prints a new key on purpose; the used one appears nowhere.
    for (name, value) in [("key", &key), ("cookie", &cookie)] {
        for output in &outputs {
            assert!(!output.contains(value.as_str()), "{name}: {output}");
        }
    }
    for value in [&selector, &csrf, &code] {
        assert!(!audit.contains(value.as_str()), "{audit}");
    }
    assert!(!logged.contains(&csrf));
    let own = log.1.lock().expect("not poisoned").clone();
    assert!(own.contains("admin console"), "{own}");
    assert!(!own.contains(&selector), "{own}");
}

#[laravel::test]
async fn a_wrong_token_setting_never_shows_its_value() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let site = Site::new().await;
    let typed = "my-own-password-1234567890";
    let mut env = ON.to_vec();
    env.retain(|(name, _)| *name != "TENANCY_PRO_ADMIN_TOKEN");
    env.push(("TENANCY_PRO_ADMIN_TOKEN", typed));
    let refused = site.scratch.app(&env).boot().await;
    let error = format!("{:?}", refused.expect_err("boot fails"));
    assert!(error.contains("TENANCY_PRO_ADMIN_TOKEN"), "{error}");
    assert!(!error.contains(typed), "{error}");
    assert!(!log.0.lock().expect("not poisoned").contains(typed));
}
