//! HTML rendering for a tenant homepage. All tenant text is escaped; colours are pre-validated.

use super::{ASSET_PREFIX, SiteProfile, SiteResponse};
use crate::scope::TenantScope;

/// The 200 answer for a profile, with its headers.
pub(crate) fn homepage_response(scope: &TenantScope, profile: &SiteProfile) -> SiteResponse {
    SiteResponse {
        status: 200,
        content_type: "text/html; charset=utf-8",
        headers: vec![
            ("X-Content-Type-Options", "nosniff"),
            (
                "Content-Security-Policy",
                "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; \
                 frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
            ),
        ],
        body: render_homepage(scope, profile).into_bytes(),
    }
}

/// Escapes text for HTML element content and quoted attribute values.
pub(crate) fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Percent-encodes a relative path for a URL, keeping `/`.
fn url_path(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The full HTML page for the scope's tenant. The scope is required so only scoped code renders
/// tenant pages; the page itself contains only the profile's content.
pub fn render_homepage(_scope: &TenantScope, profile: &SiteProfile) -> String {
    document(profile)
}

/// The page itself; the console's preview shows it before anything is saved.
pub(crate) fn document(profile: &SiteProfile) -> String {
    let mut html = String::new();
    html.push_str("<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">");
    html.push_str(&format!("<title>{}</title>", esc(profile.title())));
    html.push_str(&format!(
        "<style>body{{background:{};margin:0;font-family:sans-serif}}h1,h2{{color:{}}}p{{white-space:pre-line}}</style>",
        profile.background.as_str(),
        profile.primary.as_str()
    ));
    html.push_str("</head><body><header>");
    if let Some(logo) = profile.logo() {
        html.push_str(&format!(
            "<img src=\"{ASSET_PREFIX}{}\" alt=\"{}\">",
            esc(&url_path(logo)),
            esc(profile.title())
        ));
    }
    html.push_str(&format!("<h1>{}</h1></header><main>", esc(profile.title())));
    for s in &profile.sections {
        html.push_str(&format!(
            "<section><h2>{}</h2><p>{}</p></section>",
            esc(&s.heading),
            esc(&s.body)
        ));
    }
    html.push_str("</main></body></html>\n");
    html
}
