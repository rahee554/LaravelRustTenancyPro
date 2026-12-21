//! Tenant id in structured logs, and redaction of secrets in log text (ISO-LOG-001).
//!
//! Framework hook (laravel-rust 0.3.0, verified in the cargo registry): `laravel::context::add`
//! (`laravel-rust-core-0.3.0/src/context/values.rs:44`) stores a value in the request's context,
//! and the framework's log formatter writes every such value on every line logged in that context
//! (`laravel-rust-0.3.0/src/foundation/logging.rs:351-356` text, `:798-801` JSON). `forget`
//! removes it (`values.rs:117`). The framework has no redaction hook, so this module adds one for
//! text this crate formats itself: [`Redactor`] and [`render_line`].
//!
//! - The tenant id comes only from the immutable [`TenantContext`] (set by the resolver), never
//!   from request input.
//! - A request with no tenant context logs no tenant id. Two cases need care: a queued job
//!   inherits the context of the request that dispatched it, so a central job dispatched from a
//!   tenant request logs that tenant's id; and central work inside a tenant request keeps the
//!   tenant field unless it calls [`bind_tenant`] with `None` first.
//! - A [`Secret`] renders as `[redacted]` in `Display` and `Debug`, and does not implement
//!   `Serialize`, so it cannot enter the context's JSON values. [`Redactor`] also scrubs the raw
//!   text of known secrets from any field or message.
//!
//! # Limit: the framework's own logging is not scrubbed
//!
//! [`Redactor`] covers only lines built with [`render_line`]. The framework's own log formatter
//! is not scrubbed by it, and app code that logs through the framework's tracing macros writes
//! its message and fields unchanged. This crate does not hook the framework, so never put a
//! secret into text the framework formats.

use std::fmt::{self, Write as _};

use crate::middleware::TenantContext;
use crate::secret::Secret;

/// The log field (and context key) that carries the tenant id.
pub const TENANT_FIELD: &str = "tenant";

/// What replaces a secret value in a log line.
pub const REDACTED: &str = "[redacted]";

/// The tenant id to log for a request: `None` for central work (no tenant context).
pub fn tenant_log_id(context: Option<&TenantContext>) -> Option<&str> {
    context.map(|context| context.tenant().id.as_str())
}

/// Scrubs known secret values out of log text.
#[derive(Clone, Debug, Default)]
pub struct Redactor {
    secrets: Vec<Secret>,
}

impl Redactor {
    /// Redacts these secrets. Empty secrets are ignored: they would match everywhere.
    pub fn new(secrets: impl IntoIterator<Item = Secret>) -> Self {
        let secrets = secrets
            .into_iter()
            .filter(|secret| !secret.expose().is_empty())
            .collect();
        Self { secrets }
    }

    /// `text` with every occurrence of a known secret replaced by `[redacted]`.
    ///
    /// One pass over the original text: every match (overlapping ones included) is found,
    /// overlapping ranges are merged, and each merged range is replaced once. So `abcd` and
    /// `cdef` in `abcdef` leave no fragment, and a short secret cannot match inside a marker.
    pub fn redact(&self, text: &str) -> String {
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (start, _) in text.char_indices() {
            let rest = &text[start..];
            let longest = self
                .secrets
                .iter()
                .map(|secret| secret.expose())
                .filter(|secret| rest.starts_with(secret))
                .map(str::len)
                .max();
            let Some(len) = longest else { continue };
            let end = start + len;
            match merged.last_mut() {
                Some(last) if start < last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for (start, end) in merged {
            out.push_str(&text[at..start]);
            out.push_str(REDACTED);
            at = end;
        }
        out.push_str(&text[at..]);
        out
    }
}

/// Renders one log line: `LEVEL message key=value ... tenant=<id>`.
///
/// Every part (level, message, keys, values, tenant id) is redacted first and then escaped, so a
/// value cannot forge a second line or a second field: control characters, U+2028/U+2029,
/// backslashes and double quotes are escaped (`\n`, `\t`, `\u{1b}`, `\\`, `\"`), and `=` becomes
/// `\=` (so `tenant=globex` inside a message or value is never a field). The level and the tenant
/// id also escape spaces. A caller-supplied field named `tenant` is dropped: the tenant id comes
/// only from `context`, and a central line (`None`) carries none. Field keys are reduced to
/// `[A-Za-z0-9_.-]`.
///
/// Limit: this scrubs only text this crate formats. The framework's own log formatter is not
/// scrubbed by [`Redactor`] (see the module docs).
pub fn render_line(
    level: &str,
    message: &str,
    fields: &[(&str, &dyn fmt::Display)],
    context: Option<&TenantContext>,
    redactor: &Redactor,
) -> String {
    render(level, message, fields, tenant_log_id(context), redactor)
}

/// [`render_line`] with the tenant id given directly, for records whose tenant is not the
/// request's context (an impersonation audit written on the central side, say).
pub(crate) fn render(
    level: &str,
    message: &str,
    fields: &[(&str, &dyn fmt::Display)],
    tenant_id: Option<&str>,
    redactor: &Redactor,
) -> String {
    let mut line = String::new();
    let _ = write!(
        line,
        "{} {}",
        escape(&redactor.redact(level), true),
        escape(&redactor.redact(message), false)
    );
    for (key, value) in fields {
        let key = field_key(&redactor.redact(key));
        if key.is_empty() || key.eq_ignore_ascii_case(TENANT_FIELD) {
            continue;
        }
        let value = redactor.redact(&value.to_string());
        let _ = write!(line, " {key}={}", escape(&value, false));
    }
    if let Some(id) = tenant_id {
        let _ = write!(
            line,
            " {TENANT_FIELD}={}",
            escape(&redactor.redact(id), true)
        );
    }
    line
}

fn field_key(key: &str) -> String {
    key.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Escapes control characters, line separators, backslash, quote and `=`; with `strict`, spaces.
fn escape(text: &str, strict: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '=' => out.push_str("\\="),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            ' ' if strict => out.push_str("\\ "),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                out.extend(c.escape_default());
            }
            c => out.push(c),
        }
    }
    out
}

/// Puts the request's tenant id into the framework log context, or removes it for central work.
///
/// Must run inside the application (a request, command or job context); the framework panics
/// otherwise (`values.rs:41-43`).
#[cfg(feature = "laravel")]
pub fn bind_tenant(context: Option<&TenantContext>) {
    match tenant_log_id(context) {
        Some(id) => laravel::context::add(TENANT_FIELD, id),
        None => laravel::context::forget(TENANT_FIELD),
    }
}

/// Middleware that makes every log line of the request carry the tenant id. Put it after the
/// resolver. A request without a tenant context gets no tenant field.
#[cfg(feature = "laravel")]
#[derive(Clone, Copy, Debug, Default)]
pub struct TenantLogContext;

#[cfg(feature = "laravel")]
impl laravel::http::Middleware for TenantLogContext {
    async fn handle(
        &self,
        request: laravel::http::Request,
        next: laravel::http::Next,
    ) -> laravel::Result<laravel::http::Response> {
        bind_tenant(request.extension::<TenantContext>());
        Ok(next.run(request).await)
    }
}

#[cfg(test)]
mod tests;
