use std::sync::Arc;

use super::*;
use crate::pool::tests::tenant;

fn acme() -> TenantContext {
    TenantContext::new(Arc::new(tenant("acme")))
}

fn redactor() -> Redactor {
    Redactor::new([Secret::new("pool-test-password"), Secret::new("tok-123")])
}

#[test]
fn tenant_line_carries_the_id_from_the_context() {
    let line = render_line(
        "INFO",
        "served",
        &[("status", &200)],
        Some(&acme()),
        &redactor(),
    );
    assert_eq!(line, "INFO served status=200 tenant=acme");
}

#[test]
fn central_line_carries_no_tenant_id() {
    let line = render_line("INFO", "served", &[("status", &200)], None, &redactor());
    assert_eq!(line, "INFO served status=200");
    assert!(!line.contains("tenant"));
    assert_eq!(tenant_log_id(None), None);
}

#[test]
fn caller_cannot_forge_the_tenant_field() {
    let forged: &dyn fmt::Display = &"globex";
    let tenant_line = render_line(
        "INFO",
        "m",
        &[("tenant", forged)],
        Some(&acme()),
        &redactor(),
    );
    assert_eq!(tenant_line, "INFO m tenant=acme");
    let central = render_line(
        "INFO",
        "m",
        &[("tenant", forged), ("TENANT", forged)],
        None,
        &redactor(),
    );
    assert!(!central.contains("globex"), "{central}");
}

#[test]
fn injected_tenant_pair_in_a_value_is_not_a_field() {
    let value: &dyn fmt::Display = &"x tenant=globex";
    let central = render_line("INFO", "m", &[("k", value)], None, &redactor());
    assert_eq!(central, r"INFO m k=x tenant\=globex");
    assert!(!central.contains("tenant="), "{central}");
    let tenant_line = render_line("INFO", "m", &[("k", value)], Some(&acme()), &redactor());
    assert_eq!(tenant_line, r"INFO m k=x tenant\=globex tenant=acme");
    assert_eq!(tenant_line.matches("tenant=").count(), 1, "{tenant_line}");
    // A quote cannot close a quoted value either.
    let quoted: &dyn fmt::Display = &"a\" tenant=globex";
    let line = render_line("INFO", "m", &[("k", quoted)], None, &redactor());
    assert_eq!(line, r#"INFO m k=a\" tenant\=globex"#);
}

#[test]
fn injected_tenant_pair_in_a_message_is_not_a_field() {
    let central = render_line("INFO", "boom tenant=globex", &[], None, &redactor());
    assert_eq!(central, r"INFO boom tenant\=globex");
    assert!(!central.contains("tenant="), "{central}");
    let tenant_line = render_line(
        "INFO",
        "boom tenant=globex",
        &[],
        Some(&acme()),
        &redactor(),
    );
    assert_eq!(tenant_line, r"INFO boom tenant\=globex tenant=acme");
    assert_eq!(tenant_line.matches("tenant=").count(), 1, "{tenant_line}");
}

#[test]
fn hostile_tenant_id_is_escaped_and_redacted() {
    // A real TenantId is validated; this reaches the renderer's id path directly.
    let line = render("INFO", "m", &[], Some("a\nb c=d"), &redactor());
    assert_eq!(line, r"INFO m tenant=a\nb\ c\=d");
    let line = render("INFO", "m", &[], Some("id-tok-123"), &redactor());
    assert_eq!(line, "INFO m tenant=id-[redacted]");
}

#[test]
fn secret_values_render_as_redacted_in_every_field() {
    let secret = Secret::new("hunter2-super-secret");
    // The database password is deliberately NOT in the redactor, so the `Secret` Display path
    // is what turns it into `[redacted]`.
    let mut with_password = tenant("acme");
    with_password.database.password = Secret::new("db-only-password");
    let context = TenantContext::new(Arc::new(with_password));
    let db = context.tenant().database.password.clone();
    let raw = "password=pool-test-password";
    let line = render_line(
        "ERROR",
        "login with tok-123 failed",
        &[
            ("typed", &secret),
            ("db", &db),
            ("raw", &raw),
            ("dbg", &format!("{secret:?}")),
        ],
        Some(&context),
        &redactor(),
    );
    for leaked in [
        "hunter2-super-secret",
        "pool-test-password",
        "tok-123",
        "db-only-password",
    ] {
        assert!(!line.contains(leaked), "{leaked} leaked: {line}");
    }
    assert_eq!(line.matches(REDACTED).count(), 5, "{line}");
    assert!(line.contains("typed=[redacted]"));
    assert!(line.contains("db=[redacted]"));
    assert!(line.contains(r"raw=password\=[redacted]"));
    assert!(line.contains("login with [redacted] failed"));
}

#[test]
fn secret_as_key_and_as_level_is_redacted() {
    let r = Redactor::new([Secret::new("keysecret"), Secret::new("lvlsecret")]);
    let value: &dyn fmt::Display = &1;
    let line = render_line("lvlsecret", "m", &[("keysecret", value)], None, &r);
    assert!(
        !line.contains("keysecret") && !line.contains("lvlsecret"),
        "{line}"
    );
    assert_eq!(line, "[redacted] m _redacted_=1");
}

#[test]
fn debug_of_context_and_redactor_hold_no_secret() {
    let text = format!("{:?} {:?}", acme(), redactor());
    assert!(
        !text.contains("pool-test-password") && !text.contains("tok-123"),
        "{text}"
    );
}

#[test]
fn longer_secret_is_replaced_whole_and_empty_secret_is_ignored() {
    let r = Redactor::new([Secret::new("abc"), Secret::new("abcdef"), Secret::new("")]);
    assert_eq!(r.redact("x abcdef y abc"), "x [redacted] y [redacted]");
    assert_eq!(r.redact("plain"), "plain");
}

#[test]
fn overlapping_secrets_leave_no_fragment() {
    let r = Redactor::new([Secret::new("abcd"), Secret::new("cdef")]);
    assert_eq!(r.redact("abcdef"), "[redacted]");
    assert_eq!(r.redact("1abcdef2 cdef"), "1[redacted]2 [redacted]");
    let r = Redactor::new([Secret::new("abc"), Secret::new("cde")]);
    assert_eq!(r.redact("abcde"), "[redacted]");
    // Repeated characters: every overlapping match counts.
    let r = Redactor::new([Secret::new("aa")]);
    assert_eq!(r.redact("aaa"), "[redacted]");
}

#[test]
fn short_secrets_cannot_corrupt_markers_or_text() {
    let r = Redactor::new([Secret::new("e"), Secret::new("pass")]);
    // 'e' is inside "[redacted]"; a second pass would break the marker.
    assert_eq!(r.redact("pass here"), "[redacted] h[redacted]r[redacted]");
    let r = Redactor::new([Secret::new("d")]);
    assert_eq!(r.redact("dd"), "[redacted][redacted]");
    assert_eq!(r.redact("é d"), "é [redacted]");
}

#[test]
fn control_characters_cannot_forge_a_second_line() {
    let value: &dyn fmt::Display = &"a\nINFO forged\r";
    let line = render_line("INFO", "m\nx", &[("k y", value)], None, &redactor());
    assert!(!line.contains('\n') && !line.contains('\r'), "{line:?}");
    assert_eq!(line, r"INFO m\nx k_y=a\nINFO forged\r");
}

#[test]
fn escape_covers_ansi_tab_and_unicode_line_separators() {
    let value: &dyn fmt::Display = &"a\u{1b}[31m\tb\u{2028}c\u{2029}d";
    let line = render_line("INFO", "m", &[("k", value)], None, &redactor());
    assert_eq!(line, r"INFO m k=a\u{1b}[31m\tb\u{2028}c\u{2029}d");
    assert!(!line.contains('\u{1b}') && !line.contains('\t'));
    assert!(!line.contains('\u{2028}') && !line.contains('\u{2029}'));
    assert_eq!(escape("a\\b", false), r"a\\b");
}

#[cfg(feature = "laravel")]
mod framework {
    use laravel::Application;
    use laravel::http::{Middleware, Next, Request, Response};
    use laravel::testing::MakesHttpRequests;

    use super::*;

    /// Test-only resolver stand-in: the tenant named in `x-test-tenant` goes into the extensions.
    struct FakeResolver;

    impl Middleware for FakeResolver {
        async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
            if let Some(id) = request.header("x-test-tenant").map(str::to_owned) {
                request
                    .extensions_mut()
                    .insert(TenantContext::new(Arc::new(tenant(&id))));
            }
            Ok(next.run(request).await)
        }
    }

    /// Answers with the framework log context's tenant value, or `none`.
    async fn probe() -> String {
        match laravel::context::all().get(TENANT_FIELD) {
            Some(value) => value.to_string(),
            None => "none".to_owned(),
        }
    }

    /// Reads the context as a tenant request, then runs a central step in the same context.
    async fn probe_then_central() -> String {
        let before = probe().await;
        bind_tenant(None);
        let after = probe().await;
        format!("{before}|{after}")
    }

    fn create() -> Application {
        Application::configure()
            .with_routing(|routing, _| {
                routing.routes(|route| {
                    route
                        .get("/probe", probe)
                        .middleware(FakeResolver)
                        .middleware(TenantLogContext);
                    route
                        .get("/probe-central-step", probe_then_central)
                        .middleware(FakeResolver)
                        .middleware(TenantLogContext);
                });
            })
            .create()
    }

    #[laravel::test(app = create)]
    async fn request_log_context_carries_the_resolved_tenant_only(app: Application) {
        for id in ["acme", "globex"] {
            let response = app.get("/probe").header("x-test-tenant", id).await;
            response.assert_status(200);
            assert_eq!(response.text(), format!("\"{id}\""));
        }
        let central = app.get("/probe").await;
        central.assert_status(200);
        assert_eq!(
            central.text(),
            "none",
            "central request has no tenant field"
        );
    }

    #[laravel::test(app = create)]
    async fn central_step_after_a_tenant_forgets_the_tenant_field(app: Application) {
        let response = app
            .get("/probe-central-step")
            .header("x-test-tenant", "acme")
            .await;
        response.assert_status(200);
        assert_eq!(response.text(), "\"acme\"|none");
    }
}
