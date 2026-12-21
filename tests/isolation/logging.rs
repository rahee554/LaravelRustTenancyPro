//! Log redaction. A secret canary never appears in a rendered log line, in `Debug`, or in
//! `Display`, and a log line carries the tenant that actually made the request.

use std::fmt::Display;

use laravel_rust_tenancy_pro::logging::{REDACTED, Redactor, render_line, tenant_log_id};
use laravel_rust_tenancy_pro::{Secret, TenantDatabase};

use super::support::{
    ACME, DB_PASSWORD_ACME, DB_PASSWORD_GLOBEX, GLOBEX, LOG_SECRET, active_context, contains_any,
    database,
};

fn redactor() -> Redactor {
    Redactor::new([
        Secret::new(LOG_SECRET),
        Secret::new(DB_PASSWORD_ACME),
        Secret::new(DB_PASSWORD_GLOBEX),
    ])
}

#[test]
fn secret_canary_never_appears_in_a_rendered_line() {
    let ctx = active_context(ACME);
    let dsn = format!("mysql://svc:{LOG_SECRET}@db.internal.example/tenant_acme");
    let message = format!("connect failed, retrying with {LOG_SECRET}");
    let line = render_line(
        "error",
        &message,
        &[
            ("dsn", &dsn as &dyn Display),
            ("password", &DB_PASSWORD_ACME as &dyn Display),
        ],
        Some(&ctx),
        &redactor(),
    );
    assert!(
        !line.contains(LOG_SECRET),
        "leak: log secret in line: {line}"
    );
    assert!(
        !line.contains(DB_PASSWORD_ACME),
        "leak: db password in line: {line}"
    );
    assert!(
        line.contains(REDACTED),
        "positive: the secret was replaced: {line}"
    );
    assert!(
        line.contains("tenant=acme"),
        "positive: line names the request's tenant"
    );
}

#[test]
fn caller_cannot_spoof_the_tenant_field_of_another_tenant() {
    let ctx = active_context(ACME);
    let line = render_line(
        "info",
        "request served tenant=globex",
        &[("tenant", &GLOBEX as &dyn Display)],
        Some(&ctx),
        &redactor(),
    );
    assert!(
        line.ends_with("tenant=acme"),
        "the real tenant comes last: {line}"
    );
    // The '=' in the caller's message is escaped, so it cannot read as a real field.
    assert!(
        line.contains("tenant\\=globex"),
        "message text is escaped: {line}"
    );
    assert!(
        !line.contains(" tenant=globex"),
        "leak: a spoofed tenant field: {line}"
    );
    assert_eq!(
        line.matches("tenant=").count(),
        1,
        "only one tenant field: {line}"
    );
}

#[test]
fn newline_injection_cannot_start_a_fake_line_carrying_a_secret() {
    let plain = render_line("info", "ok", &[], Some(&active_context(ACME)), &redactor());
    assert!(plain.contains("tenant=acme"), "positive control: {plain}");
    let ctx = active_context(ACME);
    let message = format!("ok\n{LOG_SECRET}\r\ntenant=globex");
    let line = render_line("info", &message, &[], Some(&ctx), &redactor());
    assert!(
        !line.contains('\n') && !line.contains('\r'),
        "a line break escaped: {line:?}"
    );
    assert!(
        !line.contains(LOG_SECRET),
        "leak: secret after an injected break: {line}"
    );
    assert!(
        !line.contains(" tenant=globex"),
        "leak: injected tenant field: {line}"
    );
}

#[test]
fn log_line_without_a_context_names_no_tenant() {
    let line = render_line("info", "boot complete", &[], None, &redactor());
    assert!(
        !line.contains("tenant="),
        "no context, no tenant field: {line}"
    );
    assert_eq!(tenant_log_id(None), None);
    let ctx = active_context(GLOBEX);
    assert_eq!(
        tenant_log_id(Some(&ctx)),
        Some(GLOBEX),
        "positive: id of the request's tenant"
    );
}

#[test]
fn debug_output_of_tenant_types_hides_every_password() {
    let ctx = active_context(ACME);
    let acme_db: TenantDatabase = database("tenant_acme", DB_PASSWORD_ACME);
    let globex_db: TenantDatabase = database("tenant_globex", DB_PASSWORD_GLOBEX);
    let outputs = [
        format!("{ctx:?}"),
        format!("{acme_db:?}"),
        format!("{globex_db:?}"),
        format!("{:?}", Secret::new(LOG_SECRET)),
        format!("{:?}", redactor()),
    ];
    for out in &outputs {
        assert!(
            !contains_any(out, &[DB_PASSWORD_ACME, DB_PASSWORD_GLOBEX, LOG_SECRET]),
            "leak: a secret in Debug output: {out}"
        );
    }
    assert!(
        outputs[0].contains(REDACTED),
        "positive: Debug shows the redaction marker"
    );
}

#[test]
fn display_of_secrets_is_redacted() {
    let shown = format!(
        "{} {}",
        Secret::new(LOG_SECRET),
        Secret::new(DB_PASSWORD_GLOBEX)
    );
    assert!(
        !contains_any(&shown, &[LOG_SECRET, DB_PASSWORD_GLOBEX]),
        "leak: {shown}"
    );
    assert_eq!(shown, format!("{REDACTED} {REDACTED}"));
}
