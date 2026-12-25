//! Suspend and activate: what `tenant:suspend` and `tenant:activate` do, in one click.
//! Suspending needs a reason; visitors read it only when the operator ticks that.

use laravel::http::{Request, Response, StatusCode};

use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::admin_console::forms;
use crate::admin_console::registry;
use crate::admin_console::store::suspensions::{self, Suspension};
use crate::admin_console::tenant_port::{self, tenant_port};
use crate::ops::admin::{CentralTenants, set_status};
use crate::optional::optional;
use crate::registry::TenantRegistry;
use crate::tenant::{TenantId, TenantStatus};

use super::Post;

/// Longest reason, the column's size.
pub(crate) const REASON_LIMIT: usize = 500;

#[laravel::input]
struct StatusForm {
    to: Option<String>,
    reason: Option<String>,
    visible: Option<String>,
    from: Option<String>,
}

pub(super) async fn submit(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    let Some(form) = csrf::form::<StatusForm>(request).await else {
        return Ok(post.refuse(unprocessable, "The form was not complete."));
    };
    let to = match form.to.as_deref() {
        Some("suspended") => TenantStatus::Suspended,
        Some("active") => TenantStatus::Active,
        _ => return Ok(post.refuse(unprocessable, "The form was not complete.")),
    };
    let suspend = to == TenantStatus::Suspended;
    let Ok(reason) = forms::line(form.reason, REASON_LIMIT) else {
        let words = "The reason must be one line of at most 500 characters.";
        return Ok(post.refuse(unprocessable, words));
    };
    if suspend && reason.is_none() {
        return Ok(post.refuse(unprocessable, "Give a reason to suspend this tenant."));
    }
    let Some(tenant) = registry::find(post.conn, post.id()).await? else {
        return Ok(post.refuse(StatusCode::NOT_FOUND, "There is no tenant with this id."));
    };
    let Some(port) = tenant_port().await? else {
        return Ok(post.refuse(unprocessable, tenant_port::NONE));
    };
    let reason = reason.unwrap_or_default();
    let act = Act {
        actor: &post.session.operator,
        action: if suspend {
            "tenant.suspend"
        } else {
            "tenant.activate"
        },
        target: &tenant.id,
        detail: if suspend { &reason } else { "" },
    };
    let connection = crate::admin_console::central_name();
    let work = async {
        let unreadable = |error: laravel::Error| {
            crate::admin_console::audit_log::log_failure("suspension reason", &error);
            "The earlier reason could not be removed; nothing was changed.".to_owned()
        };
        // An earlier reason must not outlive this change.
        suspensions::clear(post.conn, &tenant.id)
            .await
            .map_err(unreadable)?;
        let central = CentralTenants {
            connection: &connection,
            database: port.admin().central_database(),
        };
        set_status(central, &tenant.id, to)
            .await
            .map_err(|error| error.to_string())?;
        let stored = if suspend {
            let suspension = Suspension {
                reason: reason.clone(),
                show_visitors: form.visible.as_deref() == Some("1"),
                actor: post.session.operator.clone(),
                created_at: post.arrival.now,
            };
            suspensions::save(post.conn, &tenant.id, &suspension).await
        } else {
            suspensions::clear(post.conn, &tenant.id).await
        };
        stored.map_err(|error| {
            crate::admin_console::audit_log::log_failure("suspension reason", &error);
            "The status changed, but the reason could not be stored.".to_owned()
        })
    };
    let done = audited::run(post.conn, post.arrival, act, work).await?;
    // A registered registry is the one this process resolves tenants with.
    if let Some(cache) = optional::<TenantRegistry>().await?
        && let Ok(id) = TenantId::new(&tenant.id)
    {
        cache.invalidate_tenant(&id);
    }
    Ok(match done {
        Ok(()) => {
            let page = format!("/tenants/{}", tenant.id);
            // Suspending starts from the tenant's page only.
            let from = form.from.as_deref().filter(|_| !suspend);
            post.done(from, &tenant.id, "activated", &page)
        }
        Err(why) => post.refuse(unprocessable, &why),
    })
}
