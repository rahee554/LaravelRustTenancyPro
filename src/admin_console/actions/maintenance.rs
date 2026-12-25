//! Maintenance on and off for one tenant: what `tenant:maintenance` does, in one click.

use laravel::http::{Request, Response, StatusCode};

use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::admin_console::forms;
use crate::admin_console::registry;
use crate::admin_console::tenant_port::{self, tenant_port};
use crate::maintenance::{
    MAX_MESSAGE_CHARS, MaintenanceCache, MaintenanceScope, MaintenanceStore, SqlMaintenanceStore,
    now_unix_seconds,
};
use crate::ops::maintenance::{end_maintenance, start_maintenance};
use crate::optional::optional;
use crate::request_path::unseen;
use crate::tenant::TenantId;

use super::Post;

#[laravel::input]
struct MaintenanceForm {
    state: Option<String>,
    message: Option<String>,
    from: Option<String>,
}

pub(super) async fn submit(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    let Some(form) = csrf::form::<MaintenanceForm>(request).await else {
        return Ok(post.refuse(unprocessable, "The form was not complete."));
    };
    let on = match form.state.as_deref() {
        Some("on") => true,
        Some("off") => false,
        _ => return Ok(post.refuse(unprocessable, "The form was not complete.")),
    };
    let Ok(message) = forms::line(form.message, MAX_MESSAGE_CHARS) else {
        let words = "The message must be one line of at most 500 characters.";
        return Ok(post.refuse(unprocessable, words));
    };
    let found = registry::find(post.conn, post.id()).await?;
    let Some((tenant, id)) = found.and_then(|t| TenantId::new(&t.id).ok().map(|id| (t, id))) else {
        return Ok(post.refuse(StatusCode::NOT_FOUND, "There is no tenant with this id."));
    };
    let store = SqlMaintenanceStore::new(crate::admin_console::central_name());
    let scope = MaintenanceScope::Tenant(id);
    let port = tenant_port().await?;
    if on && port.is_none() {
        return Ok(post.refuse(unprocessable, tenant_port::NONE));
    }
    // The button of a list sends no message, and that list may be old: it starts maintenance, it
    // does not change maintenance that is on. The form of the tenant's page does.
    if on && form.from.as_deref() == Some("list") {
        let now = store.load().await;
        let now = now.map_err(|error| laravel::Error::msg(error.to_string()))?;
        if now.get(&scope).is_some() {
            return Ok(post.done(Some("list"), &tenant.id, "maintenance-kept", ""));
        }
    }
    let act = Act {
        actor: &post.session.operator,
        action: if on {
            "tenant.maintenance_on"
        } else {
            "tenant.maintenance_off"
        },
        target: &tenant.id,
        detail: message.as_deref().unwrap_or_default(),
    };
    let work = async {
        let done = match (&port, on) {
            (Some(port), true) => {
                let now = now_unix_seconds();
                let confirm = Some(tenant.id.as_str());
                start_maintenance(
                    port.admin(),
                    &store,
                    &scope,
                    message.clone(),
                    None,
                    confirm,
                    now,
                )
                .await
            }
            _ => end_maintenance(&store, &scope).await,
        };
        done.map(drop).map_err(|error| error.to_string())
    };
    let done = audited::run(post.conn, post.arrival, act, work).await?;
    // This process answers from its own cache.
    if let Some(cache) = optional::<MaintenanceCache>().await? {
        cache.invalidate();
    }
    // Never say that visitors are stopped when they are not.
    if done.is_ok()
        && let Some(why) = visitors_do_not_see(&scope, on).await
    {
        return Ok(post.refuse(StatusCode::CONFLICT, &why));
    }
    Ok(match done {
        Ok(()) => {
            let what = if on {
                "maintenance-on"
            } else {
                "maintenance-off"
            };
            let page = format!("/tenants/{}", tenant.id);
            post.done(form.from.as_deref(), &tenant.id, what, &page)
        }
        Err(why) => post.refuse(unprocessable, &why),
    })
}

/// Why the change that was just saved does not reach visitors, with the line that is missing.
async fn visitors_do_not_see(scope: &MaintenanceScope, on: bool) -> Option<String> {
    let state = if on {
        "Maintenance is saved, but visitors do not see it."
    } else {
        "Maintenance is removed here, but visitors still see it."
    };
    match unseen(scope, on).await {
        Ok(why) => why.map(|why| format!("{state} {why}")),
        Err(error) => {
            let error = laravel::Error::msg(error.to_string());
            crate::admin_console::audit_log::log_failure("maintenance", &error);
            Some("The change is saved, but it could not be read back.".to_owned())
        }
    }
}
