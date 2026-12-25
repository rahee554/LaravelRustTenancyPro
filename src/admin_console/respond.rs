//! Every response of the console is made here, so each one carries the headers of ADR-0013
//! section 8, and the session cookie is written in one place.

use laravel::http::{Response, StatusCode};

use super::layout;
use crate::secret::Secret;

/// The session cookie. The `__Host-` prefix stops a sibling subdomain from planting it.
pub(crate) const COOKIE: &str = "__Host-tenancy_admin";

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
                   connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

const HEADERS: [(&str, &str); 7] = [
    ("content-security-policy", CSP),
    ("cache-control", "no-store"),
    ("referrer-policy", "same-origin"),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
];

/// A response of this content type with the console's headers.
pub(crate) fn with_body(
    status: StatusCode,
    content_type: &'static str,
    body: String,
    https: bool,
) -> Response {
    let response = Response::new(body)
        .with_status(status)
        .with_header("content-type", content_type);
    secured(response, https)
}

/// `response` with the console's headers. HSTS only over HTTPS.
pub(crate) fn secured(mut response: Response, https: bool) -> Response {
    for (name, value) in HEADERS {
        response = response.with_header(name, value);
    }
    if https {
        response = response.with_header("strict-transport-security", "max-age=31536000");
    }
    response
}

/// An HTML page.
pub(crate) fn html(status: StatusCode, body: String, https: bool) -> Response {
    with_body(status, "text/html; charset=utf-8", body, https)
}

/// A tenant's page shown as a preview: its inline style runs, nothing else does, and the
/// sandbox gives it an origin of its own, so it has none of the console's rights.
pub(crate) fn sandboxed(body: String, https: bool) -> Response {
    const PREVIEW: &str = "default-src 'none'; style-src 'unsafe-inline'; sandbox; \
                           form-action 'none'; base-uri 'none'; frame-ancestors 'none'";
    let mut response = Response::new(body).with_header("content-type", "text/html; charset=utf-8");
    for (name, value) in HEADERS {
        let value = if name == "content-security-policy" {
            PREVIEW
        } else {
            value
        };
        response = response.with_header(name, value);
    }
    if https {
        response = response.with_header("strict-transport-security", "max-age=31536000");
    }
    response
}

/// `303 See Other` to a console path.
pub(crate) fn redirect(to: &str, https: bool) -> Response {
    html(StatusCode::SEE_OTHER, String::new(), https).with_header("location", to)
}

/// The answer to a request the console knows but will not do.
pub(crate) fn forbidden(https: bool) -> Response {
    let body = layout::notice("Refused", "This request was refused.");
    html(StatusCode::FORBIDDEN, body, https)
}

/// The answer to an internal failure. It says nothing about the cause.
pub(crate) fn failed(https: bool) -> Response {
    let body = layout::notice("Something went wrong", "Look at the server's log.");
    html(StatusCode::INTERNAL_SERVER_ERROR, body, https)
}

/// Sets the session cookie.
pub(crate) fn with_session(response: Response, id: &Secret) -> Response {
    let cookie = format!(
        "{COOKIE}={}; Path=/; Secure; HttpOnly; SameSite=Strict",
        id.expose()
    );
    response.with_header("set-cookie", cookie.as_str())
}

/// Removes the session cookie from the browser.
pub(crate) fn without_session(response: Response) -> Response {
    let cookie = format!("{COOKIE}=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0");
    response.with_header("set-cookie", cookie.as_str())
}
