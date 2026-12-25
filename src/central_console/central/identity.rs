//! What a tenant's own page shows first: which tenant answered, and what its database says.

use laravel::http::{IntoResponse, Json, Request, Response};
use serde_json::{Value, json};

use super::client::Target;
use super::ops::skipped;
use super::tenants;
use crate::central_console::call::not_found;
use crate::central_console::state::state;

/// `GET /tests/api/identity?tenant=`: one request to the tenant's own host. It only looks: the
/// probe tables are not made for it.
pub(crate) async fn show(request: &Request) -> laravel::Result<Response> {
    let state = state().await?;
    let Some(tenant) = tenants::named(&state, request).await? else {
        return Ok(not_found("there is no tenant with this id"));
    };
    let path = format!("{}/identity?look=1", state.probes.api);
    let reply = Target::of(request).get(&tenant.host, &path, &[]).await;
    let answer = match (&reply.json, skipped(&reply)) {
        (_, Some(reason)) => json!({ "skipped": reason }),
        (Some(body), None) if reply.status == 200 => body.clone(),
        _ => json!({ "status_code": reply.status, "error": reply.snippet() }),
    };
    Ok(Json::<Value>(answer).into_response())
}
