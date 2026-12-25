//! Links signed for one tenant. This signs one; the console then opens it on this tenant, on
//! another tenant, and with the tenant in it changed.

use laravel::http::{Json, Request};
use laravel::time::ToSpan;
use serde_json::{Value, json};

use super::Probe;
use crate::central_console::stats::Checks;
use crate::middleware::TenantContext;
use crate::signed::{SignedError, TENANT_PARAMETER, check_request, with_tenant};

/// `GET /probe/signed-target`: whether the link is good for the tenant of this host.
pub(super) async fn target(request: Request) -> Json<Value> {
    let resolved = request
        .extension::<TenantContext>()
        .map(|c| c.tenant().id.clone());
    let ignored = laravel::config()
        .app
        .signed_url_ignore
        .iter()
        .any(|name| name == TENANT_PARAMETER);
    let query = request.uri().query().unwrap_or_default();
    let signature = request.has_valid_signature();
    let result = match check_request(ignored, signature, query, resolved.as_ref()) {
        Ok(()) => "ok".to_owned(),
        Err(error) => error.to_string(),
    };
    Json(json!({ "tenant": resolved.map(|t| t.as_str().to_owned()), "result": result }))
}

/// `POST /probe/signed`.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = Probe::of(&request)?;
    let tenant = &probe.context.tenant().id;
    let mut checks = Checks::default();
    let params = vec![("invoice".to_owned(), "42".to_owned())];
    let taken = vec![(TENANT_PARAMETER.to_owned(), "x".to_owned())];
    checks.add(
        "reserved_parameter_refused",
        with_tenant(taken, Some(tenant)) == Err(SignedError::Reserved),
        "an application parameter with the reserved name",
    );
    checks.add(
        "no_tenant_refused",
        with_tenant(params.clone(), None) == Err(SignedError::NoTenant),
        "signing without a tenant",
    );
    let named =
        with_tenant(params, Some(tenant)).map_err(|e| laravel::Error::msg(e.to_string()))?;
    let url = laravel::url::temporary_signed_route(target, 30.minutes(), named)?;
    // The path and query only: the console sends them to the hosts it wants to test.
    let path = url
        .split_once("://")
        .and_then(|(_, rest)| rest.find('/').map(|at| rest[at..].to_owned()))
        .unwrap_or_default();
    checks.add(
        "link_names_the_tenant",
        path.contains(&format!("{TENANT_PARAMETER}={tenant}")),
        "the signed part names this tenant",
    );
    Ok(probe.answer(checks, json!({ "path": path })))
}
