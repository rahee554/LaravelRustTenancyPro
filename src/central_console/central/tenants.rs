//! The tenants the console shows, in a natural order: `tenant2` before `tenant10`.

use laravel::http::{Json, Request};
use serde_json::{Value, json};

use crate::central_console::directory::ConsoleTenant;
use crate::central_console::state::{ConsoleState, query, state};

/// The id split into its text and its trailing number, for sorting.
fn natural(id: &str) -> (&str, u64) {
    let text = id.trim_end_matches(|c: char| c.is_ascii_digit());
    (text, id[text.len()..].parse().unwrap_or(0))
}

/// Every tenant of the console's directory: by engine, then by name and number.
pub(crate) async fn all(state: &ConsoleState) -> laravel::Result<Vec<ConsoleTenant>> {
    let mut tenants = state.options.directory().tenants().await?;
    tenants.sort_by(|a, b| {
        a.engine
            .cmp(&b.engine)
            .then_with(|| natural(&a.id).cmp(&natural(&b.id)))
    });
    Ok(tenants)
}

/// Whether a tenant answers requests now, so a run against it means something.
pub(crate) fn servable(tenant: &ConsoleTenant) -> bool {
    tenant.status == "active" && !tenant.host.is_empty()
}

/// `GET /tests/api/tenants`: the tenants, and what this server can and cannot test.
pub(crate) async fn show() -> laravel::Result<Json<Value>> {
    let state = state().await?;
    let tenants = all(&state).await?;
    let demo = crate::central_console::demo::summary().await;
    Ok(Json(json!({
        "tenants": tenants,
        "redis": { "configured": state.redis },
        "probe_tables": state.options.fixtures().is_some(),
        "operations": state.options.operations(),
        "max_jobs": state.options.max_jobs(),
        "demo": demo,
    })))
}

/// The tenant named by `?tenant=`, if the directory has it.
pub(crate) async fn named(
    state: &ConsoleState,
    request: &Request,
) -> laravel::Result<Option<ConsoleTenant>> {
    let id = query(request, "tenant").unwrap_or_default().to_owned();
    Ok(all(state).await?.into_iter().find(|t| t.id == id))
}

#[cfg(test)]
mod tests {
    use super::natural;

    #[test]
    fn numbers_sort_as_numbers() {
        let mut ids = ["tenant10", "tenant2", "acme", "tenant1"];
        ids.sort_by(|a, b| natural(a).cmp(&natural(b)));
        assert_eq!(ids, ["acme", "tenant1", "tenant2", "tenant10"]);
    }
}
