//! What a visitor of a tenant in maintenance gets: the page, JSON, or a redirect to the page.
//!
//! The page is one file: no other address of the tenant answers, so its style, script and logo are
//! in it. The policy names the two blocks by their hash and allows nothing else but asking its own
//! address whether maintenance is over. The message is the operator's text, escaped, never markup.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::http::{Request, Response};
use sha2::{Digest, Sha256};

use super::look::{Look, visible};
use super::{MAINTENANCE_STATUS, logged, plain};
use crate::backend::BoxFuture;
use crate::maintenance::MaintenanceState;
use crate::optional::optional;
use crate::site::{Colour, esc};
use crate::tenant::TenantId;

const STYLE: &str = include_str!("../../../resources/maintenance/page.css");
const SCRIPT: &str = include_str!("../../../resources/maintenance/page.js");

/// The accent of the package's mark, for a tenant without a colour: on light, on dark.
const ACCENT: [&str; 2] = ["#c2410c", "#f97342"];
/// The page's background and text, on light and on dark, as in `page.css`.
const LIGHT: ([u8; 3], [u8; 3]) = ([0xe4, 0xeb, 0xee], [0x12, 0x30, 0x3d]);
const DARK: ([u8; 3], [u8; 3]) = ([0x0c, 0x1f, 0x29], [0xe7, 0xef, 0xf2]);

/// The tenant in maintenance, for a page of the application's own.
#[derive(Debug)]
#[non_exhaustive]
pub struct MaintenanceVisit<'a> {
    /// The tenant.
    pub tenant: &'a TenantId,
    /// The operator's message, as typed: escape it.
    pub message: Option<&'a str>,
    /// The seconds in `Retry-After`.
    pub retry_after: u64,
    /// The address of the tenant's first page, for when maintenance is over.
    pub home: &'a str,
}

/// The application's own maintenance page. Register it as `dyn MaintenancePage`.
///
/// It answers `/maintenance` of a tenant in maintenance. Every other address of that tenant sends
/// visitors there, so the page has to bring its style and images along. The status 503,
/// `Retry-After` and `Cache-Control: no-store` are set for it. It runs outside the tenant's scope:
/// a query without a connection's name fails.
pub trait MaintenancePage: Send + Sync {
    /// The page; `None` for the package's.
    fn page<'a>(&'a self, visit: MaintenanceVisit<'a>) -> BoxFuture<'a, Option<Response>>;
}

/// Whether the client wants data and not a page: it prefers JSON, is a script that takes anything,
/// or sends JSON itself, as a webhook does.
pub(super) fn wants_json(request: &Request) -> bool {
    let types = request.acceptable_types();
    let anything = types.first().is_none_or(|first| first == "*/*");
    let sent = request.header("content-type").unwrap_or_default();
    let sent = sent.split(';').next().unwrap_or_default().trim();
    let sent = sent.to_ascii_lowercase();
    request.wants_json()
        || anything && (request.ajax() || sent.ends_with("/json") || sent.ends_with("+json"))
}

fn refused(body: String, content_type: &str, state: &MaintenanceState) -> Response {
    held(Response::new(body), state).with_header("content-type", content_type)
}

/// The headers every answer has, whoever made it.
fn held(response: Response, state: &MaintenanceState) -> Response {
    response
        .with_status(MAINTENANCE_STATUS)
        .with_header("x-content-type-options", "nosniff")
        .with_header("cache-control", "no-store")
        .with_header("retry-after", state.retry_after().to_string())
}

pub(super) fn json(state: &MaintenanceState) -> Response {
    logged();
    let body = serde_json::json!({
        "message": state.body(),
        "retry_after": state.retry_after(),
    });
    refused(body.to_string(), "application/json", state)
}

/// To the page: 302, and 303 after a form, so the browser asks for the page and does not send the
/// form again. Never a permanent redirect: a browser would keep that after maintenance is over.
pub(super) fn redirect(request: &Request, to: &str) -> Response {
    let reads = matches!(request.method().as_str(), "GET" | "HEAD");
    Response::new("")
        .with_status(if reads { 302 } else { 303 })
        .with_header("location", to)
        .with_header("cache-control", "no-store")
}

/// The page at its own address: the application's, or else the package's.
pub(super) async fn page(
    tenant: &TenantId,
    state: &MaintenanceState,
    look: impl Future<Output = Look>,
    home: &str,
) -> Response {
    logged();
    if let Ok(Some(own)) = optional::<dyn MaintenancePage>().await {
        let visit = MaintenanceVisit {
            tenant,
            message: state.message.as_deref(),
            retry_after: state.retry_after(),
            home,
        };
        if let Some(response) = own.page(visit).await {
            return held(response, state);
        }
    }
    own_page(state, &look.await, home)
}

/// The answer where no redirect can be made: the page itself for a browser, or data, or a line of
/// text.
pub(super) fn direct(request: &Request, state: &MaintenanceState) -> Response {
    if wants_json(request) {
        return json(state);
    }
    let types = request.acceptable_types();
    if types.iter().any(|kind| kind == "text/html") {
        logged();
        return own_page(state, &Look::default(), request.path());
    }
    plain(state)
}

/// The package's page.
fn own_page(state: &MaintenanceState, look: &Look, home: &str) -> Response {
    let style = style(look);
    let policy = format!(
        "default-src 'none'; style-src 'sha256-{}'; script-src 'sha256-{}'; img-src data:; \
         connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        hash(&style),
        hash(SCRIPT)
    );
    refused(
        document(state, look, home, &style),
        "text/html; charset=utf-8",
        state,
    )
    .with_header("content-security-policy", policy)
    .with_header("x-frame-options", "DENY")
    .with_header("referrer-policy", "no-referrer")
}

fn hash(block: &str) -> String {
    STANDARD.encode(Sha256::digest(block.as_bytes()))
}

/// The style with the tenant's colour. Every value is a checked colour.
fn style(look: &Look) -> String {
    let shown = |(ground, ink), fallback: &str| match &look.colour {
        Some(colour) => visible(colour, ground, ink),
        None => fallback.to_owned(),
    };
    let plate = look.logo.as_ref().map(|(_, plate)| plate);
    format!(
        ":root {{ --on-light: {}; --on-dark: {}; --plate: {}; }}\n{STYLE}",
        shown(LIGHT, ACCENT[0]),
        shown(DARK, ACCENT[1]),
        plate.map_or("transparent", Colour::as_str)
    )
}

const DISKS: &str = "<svg class=\"disks\" viewBox=\"-2 -12 212 124\" aria-hidden=\"true\">\
     <g><path d=\"M0 81a62 15 0 0 1 124 0v14a62 15 0 0 1-124 0z\"/>\
     <ellipse cx=\"62\" cy=\"81\" rx=\"61\" ry=\"14.2\"/></g>\
     <g class=\"own\"><path d=\"M0 48a62 15 0 0 1 124 0v14a62 15 0 0 1-124 0z\"/>\
     <ellipse cx=\"62\" cy=\"48\" rx=\"61\" ry=\"14.2\"/>\
     <ellipse class=\"check\" cx=\"62\" cy=\"48\" rx=\"34\" ry=\"7\" pathLength=\"100\"/></g>\
     <g class=\"top\"><path d=\"M0 15a62 15 0 0 1 124 0v14a62 15 0 0 1-124 0z\"/>\
     <ellipse cx=\"62\" cy=\"15\" rx=\"61\" ry=\"14.2\"/></g></svg>";

fn document(state: &MaintenanceState, look: &Look, home: &str, style: &str) -> String {
    let name = look.name.as_deref().map(esc);
    let title = match &name {
        Some(name) => format!("Maintenance in progress, {name}"),
        None => "Maintenance in progress".to_owned(),
    };
    let logo = match &look.logo {
        Some((address, _)) => format!("<img class=\"logo\" src=\"{address}\" alt=\"\">"),
        None => String::new(),
    };
    let name = name.map_or_else(String::new, |name| format!("<p class=\"name\">{name}</p>"));
    let message = match &state.message {
        Some(message) => format!("<p class=\"message\" dir=\"auto\">{}</p>", esc(message)),
        None => String::new(),
    };
    // Without scripts the browser asks again by itself, and is sent on when maintenance is over.
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{title}</title><style>{style}</style>\
         <noscript><meta http-equiv=\"refresh\" content=\"30\"></noscript></head>\
         <body><main data-home=\"{}\"><header>{logo}{name}</header>\
         <div class=\"stage\">{DISKS}<div class=\"words\"><h1>Maintenance in progress</h1>\
         <p class=\"later\">Please try again later.</p>{message}</div></div>\
         <p class=\"note\">This page checks every half minute and opens the site as soon as it is \
         back.</p></main><script type=\"module\">{SCRIPT}</script></body></html>\n",
        esc(home)
    )
}
