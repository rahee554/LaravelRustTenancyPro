//! End-to-end checks of tenant-signed URLs against the framework's own signer and verifier.
//!
//! The URL is signed by `laravel::url::temporary_signed_route` (HMAC-SHA256 over origin, path and
//! query with `APP_KEY`) and checked by `Request::has_valid_signature` (constant-time
//! `verify_slice`), then by [`check_request`]. Every tampering below goes through both.

use laravel::Application;
use laravel::http::Request;
use laravel::testing::MakesHttpRequests;
use laravel::time::ToSpan;

use super::*;

/// The framework's own test key (a valid 32-byte AES-256 key).
const KEY: &str = "base64:2fl+Ktvkfl+Fuz4Qp/A75G2RTiWVA/ZoKZvp6fiiM10=";

const OK: &str = "ok";

fn resolved(request: &Request) -> Option<TenantId> {
    request
        .header("x-test-tenant")
        .and_then(|id| TenantId::new(id).ok())
}

/// Signs `/invoices?invoice=42&_tenant=<x-test-tenant>` for 30 minutes.
async fn sign(request: Request) -> String {
    let invoice = vec![("invoice".to_owned(), "42".to_owned())];
    match with_tenant(invoice, resolved(&request).as_ref()) {
        Ok(params) => laravel::url::temporary_signed_route(show, 30.minutes(), params)
            .unwrap_or_else(|err| format!("error: {err}")),
        Err(err) => format!("error: {err}"),
    }
}

fn decide(request: &Request) -> String {
    let ignored = laravel::config()
        .app
        .signed_url_ignore
        .iter()
        .any(|name| name == TENANT_PARAMETER);
    let query = request.uri().query().unwrap_or_default();
    match check_request(
        ignored,
        request.has_valid_signature(),
        query,
        resolved(request).as_ref(),
    ) {
        Ok(()) => OK.to_owned(),
        Err(err) => err.to_string(),
    }
}

async fn show(request: Request) -> String {
    decide(&request)
}

/// Same check on another path, so a signed `/invoices` URL can be moved here.
async fn receipt(request: Request) -> String {
    decide(&request)
}

fn routed(app: laravel::foundation::ApplicationBuilder) -> Application {
    app.with_env("APP_KEY", KEY)
        .with_routing(|routing, _| {
            routing.routes(|route| {
                route.get("/sign", sign);
                route.get("/invoices", show);
                route.get("/receipts", receipt);
            });
        })
        .create()
}

fn create() -> Application {
    routed(Application::configure())
}

/// An application that lists `_tenant` in `APP_SIGNED_URL_IGNORE`: a misconfiguration.
fn create_ignoring() -> Application {
    routed(Application::configure().with_env("APP_SIGNED_URL_IGNORE", TENANT_PARAMETER))
}

/// The path and query of an absolute URL.
fn path_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.find('/').map_or("/", |at| &rest[at..]).to_owned()
}

async fn signed_for(app: &Application, tenant: &str) -> String {
    let response = app.get("/sign").header("x-test-tenant", tenant).await;
    response.assert_status(200);
    let url = response.text();
    assert!(url.contains("signature="), "not a signed URL: {url}");
    assert!(url.contains("_tenant="), "no tenant in the URL: {url}");
    assert!(url.contains("expires="), "no expiry in the URL: {url}");
    path_of(&url)
}

async fn visit(app: &Application, path: &str, tenant: &str) -> String {
    app.get(path).header("x-test-tenant", tenant).await.text()
}

#[laravel::test(app = create)]
async fn an_untampered_url_opens_only_for_its_tenant(app: Application) {
    let url = signed_for(&app, "acme").await;
    assert!(url.contains("_tenant=acme"), "{url}");
    assert_eq!(visit(&app, &url, "acme").await, OK);
    // A genuine signature for acme does not open the route for globex.
    assert_eq!(
        visit(&app, &url, "globex").await,
        SignedError::TenantMismatch.to_string()
    );
}

#[laravel::test(app = create)]
async fn a_tampered_tenant_path_expiry_or_signature_is_refused(app: Application) {
    let url = signed_for(&app, "acme").await;
    let signature_at = url.find("signature=").expect("signed") + "signature=".len();
    let flipped_last = {
        let mut bytes = url.clone().into_bytes();
        let last = bytes.last_mut().expect("non-empty signature");
        *last = if *last == b'0' { b'1' } else { b'0' };
        String::from_utf8(bytes).expect("ascii url")
    };
    let tampered = [
        // Tenant changed, and visited as the new tenant so only the signature can refuse it.
        (url.replace("_tenant=acme", "_tenant=globex"), "globex"),
        // Tenant parameter removed.
        (url.replace("_tenant=acme&", ""), "acme"),
        // Path moved to another route that runs the same check.
        (url.replacen("/invoices", "/receipts", 1), "acme"),
        // Other signed parameter changed.
        (url.replace("invoice=42", "invoice=43"), "acme"),
        // Expiry extended.
        (url.replace("expires=", "expires=9"), "acme"),
        // One hex digit of the signature changed (checked in constant time by the framework).
        (flipped_last, "acme"),
        // Signature truncated.
        (url[..url.len() - 1].to_owned(), "acme"),
        // Signature removed.
        (url[..signature_at].to_owned(), "acme"),
    ];
    for (path, tenant) in tampered {
        assert_eq!(
            visit(&app, &path, tenant).await,
            SignedError::InvalidSignature.to_string(),
            "{path}"
        );
    }
    // The untampered URL still works, so the refusals above came from the tampering.
    assert_eq!(visit(&app, &url, "acme").await, OK);
}

#[laravel::test(app = create)]
async fn an_expired_url_is_refused(app: Application) {
    let url = signed_for(&app, "acme").await;
    app.travel(29.minutes());
    assert_eq!(visit(&app, &url, "acme").await, OK);
    app.travel(2.minutes());
    assert_eq!(
        visit(&app, &url, "acme").await,
        SignedError::InvalidSignature.to_string()
    );
}

#[laravel::test(app = create)]
async fn signing_without_a_tenant_fails_closed(app: Application) {
    let response = app.get("/sign").await;
    assert_eq!(response.text(), format!("error: {}", SignedError::NoTenant));
}

/// With `_tenant` in `APP_SIGNED_URL_IGNORE` a client could change it, so the package refuses the
/// request as a configuration error before looking at the signature.
#[laravel::test(app = create_ignoring)]
async fn an_ignored_tenant_parameter_is_refused(app: Application) {
    let url = signed_for(&app, "acme").await;
    let moved = url.replace("_tenant=acme", "_tenant=globex");
    assert_eq!(
        visit(&app, &moved, "globex").await,
        SignedError::Ignored.to_string()
    );
}

#[laravel::test(app = create)]
async fn the_signing_key_never_appears_in_output(app: Application) {
    let url = signed_for(&app, "acme").await;
    let secret = KEY.trim_start_matches("base64:");
    assert!(!url.contains(secret));
    let config = format!("{:?}", app.config().app);
    assert!(config.contains("[redacted]"), "{config}");
    assert!(!config.contains(secret), "{config}");
    for err in [
        SignedError::InvalidSignature,
        SignedError::TenantMismatch,
        SignedError::Ignored,
    ] {
        assert!(!format!("{err} {err:?}").contains(secret));
    }
}
