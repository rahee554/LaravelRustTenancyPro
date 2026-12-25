//! Signed resume and webhook links of a tenant's run.
//!
//! A link names its tenant (`_tenant`) and its step (`token`), always expires, and is signed by the
//! framework over the host, path and query. The route refuses it in any other tenant. The first
//! value a `wait_for` takes wins, so a second click changes nothing; once the run has ended the
//! answer is 404. An inbox (`Run::inbox_for`) reads every value, so its links repeat.

use laravel::axum::extract::Query;
use laravel::http::{Method, Request, StatusCode};
use laravel::routing::Router;
use laravel::time::Moment;
use laravel::workflow::{Resumed, Token};
use serde::Serialize;
use serde_json::Value;

use crate::signed::{TENANT_PARAMETER, check_request, with_tenant};
use crate::tenancy::current_tenant;

/// The path [`routes`] serves.
pub const RESUME_PATH: &str = "/_tenancy/workflows/resume";

const TOKEN: &str = "token";
const VALUE: &str = "value";
const EXPIRES: &str = "expires";

/// Serves the links. Mount it in routes that identify the tenant and have no CSRF check, such as
/// the application's `api` routes: an outside service that posts to a webhook has no CSRF token.
pub fn routes(route: &mut Router) {
    route.on(&[Method::GET, Method::POST], RESUME_PATH, accept);
}

/// A link that resumes the current tenant's run waiting on `token` with `value`, until `expires`.
///
/// Build it in the tenant: in a request, or a step under [`in_tenant`](super::in_tenant).
/// `parameters` are further route parameters, such as the `{tenant}` of a domain group. The link is
/// on the current request's host, or `APP_URL` in a worker unless the route has its own domain.
///
/// Anyone who holds the link can use it, and a mail scanner that opens it counts as a click.
///
/// # Errors
///
/// No current tenant, a parameter named `_tenant`, `token` or `value`, a value that does not
/// serialize, [`routes`] not mounted, or no `APP_KEY`.
#[track_caller]
pub fn resume_url<T: Serialize>(
    token: impl Into<Token<T>>,
    value: T,
    expires: impl Into<Moment>,
    parameters: Vec<(String, String)>,
) -> laravel::Result<String> {
    let value = serde_json::to_string(&value)?;
    let token: Token<T> = token.into();
    link(String::from(token), Some(value), expires, parameters)
}

/// A callback URL that an outside service `POST`s JSON to, to resume the current tenant's run
/// waiting on `token`. See [`resume_url`]. The holder chooses the body.
///
/// # Errors
///
/// As [`resume_url`].
#[track_caller]
pub fn webhook_url(
    token: impl Into<String>,
    expires: impl Into<Moment>,
    parameters: Vec<(String, String)>,
) -> laravel::Result<String> {
    link(token.into(), None, expires, parameters)
}

#[track_caller]
fn link(
    token: String,
    value: Option<String>,
    expires: impl Into<Moment>,
    parameters: Vec<(String, String)>,
) -> laravel::Result<String> {
    let tenant = current_tenant().map_err(|error| laravel::Error::msg(error.to_string()))?;
    if parameters
        .iter()
        .any(|(name, _)| name == TOKEN || name == VALUE)
    {
        return Err(laravel::Error::msg(
            "`token` and `value` are reserved in workflow links",
        ));
    }
    let mut named = with_tenant(parameters, Some(&tenant))
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    named.push((TOKEN.to_owned(), token));
    if let Some(value) = value {
        named.push((VALUE.to_owned(), value));
    }
    laravel::url::temporary_signed_route(accept, expires, named)
}

/// Resumes from a link: 202 when a run of this tenant took the value, 404 when none holds the
/// token.
async fn accept(request: Request) -> laravel::Result<StatusCode> {
    // A link checker or a prefetch must resume nothing.
    if request.method() == Method::HEAD || request.prefetch() {
        return Err(laravel::abort_with(
            405,
            "This request does not resume a workflow.",
        ));
    }
    let query = request.uri().query().unwrap_or_default();
    let ignored = laravel::config()
        .app
        .signed_url_ignore
        .iter()
        .any(|name| [TENANT_PARAMETER, TOKEN, VALUE, EXPIRES].contains(&name.as_str()));
    let tenant = current_tenant().ok();
    check_request(
        ignored,
        request.has_valid_signature(),
        query,
        tenant.as_ref(),
    )
    .map_err(|error| laravel::abort_with(403, error.to_string()))?;

    let Query(pairs) = Query::<Vec<(String, String)>>::try_from_uri(request.uri())
        .map_err(|_| laravel::abort_with(400, "Unreadable query."))?;
    let param = |name: &str| {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    // A link signed without an expiry was not made here.
    if param(EXPIRES).is_none() {
        return Err(laravel::abort_with(403, "The link does not expire."));
    }
    let token = param(TOKEN)
        .ok_or_else(|| laravel::abort_with(400, "Not a workflow link."))?
        .to_owned();
    let value: Value = match param(VALUE) {
        Some(value) => {
            serde_json::from_str(value).map_err(|_| laravel::abort_with(400, "Invalid value."))?
        }
        None if request.method() != Method::POST => {
            return Err(laravel::abort_with(405, "Send this link with POST."));
        }
        None => match request.content() {
            Some(body) if !body.is_empty() => serde_json::from_slice(body)
                .map_err(|_| laravel::abort_with(400, "Invalid JSON body."))?,
            _ => Value::Null,
        },
    };
    Ok(match laravel::workflow::resume(token, value).await? {
        Resumed::NotFound => StatusCode::NOT_FOUND,
        _ => StatusCode::ACCEPTED,
    })
}
