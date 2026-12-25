//! `POST /tenants/{id}/abandon`: gives up a tenant whose creation never finished, where no
//! `tenant:drop` exists for it. Only the row and its domains go. The database file stays: it may
//! be one that this create refused to take over.

use laravel::http::{Request, Response, StatusCode};

use super::Post;
use crate::admin_console::audited::{self, Act};
use crate::admin_console::auth::csrf;
use crate::admin_console::auth::fresh_code::{self, Fresh};
use crate::admin_console::pages::abandon::{self as page, Refused};
use crate::admin_console::store::jobs;
use crate::admin_console::tenant_port::{self, tenant_port};
use crate::admin_console::{audit_log, layout, registry, respond, tenant_domains};
use crate::ops::admin::give_up_command;
use crate::tenant::{TenantId, TenantStatus};

const UNREADABLE: &str = "This tenant could not be read.";
const STAYS: &str = "The tenant could not be given up. It is still there.";

#[laravel::input]
struct AbandonForm {
    abandon: Option<String>,
    code: Option<String>,
}

pub(super) async fn submit(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    let Some(form) = csrf::form::<AbandonForm>(request).await else {
        return Ok(post.refuse(unprocessable, "The form was not complete."));
    };
    let tenant = registry::find(post.conn, post.id()).await?;
    let known = tenant.and_then(|row| TenantId::new(&row.id).ok().map(|id| (row, id)));
    let Some((tenant, id)) = known else {
        return Ok(post.refuse(StatusCode::NOT_FOUND, "There is no tenant with this id."));
    };
    let Some(port) = tenant_port().await? else {
        return Ok(post.refuse(unprocessable, tenant_port::NONE));
    };
    if port.has_commands() {
        let words = format!("Run {} on the server.", give_up_command(id.as_str()));
        return Ok(post.refuse(unprocessable, &words));
    }
    // The store's own words are not repeated.
    let Ok(Some(stored)) = port.admin().find(&id).await else {
        return Ok(post.refuse(unprocessable, UNREADABLE));
    };
    match port.admin().provisioning(&id).await {
        Ok(true) if stored.status != TenantStatus::Active => {}
        Ok(true) => return Ok(post.refuse(unprocessable, "Suspend this tenant first.")),
        Ok(false) => {
            let words = "This tenant was created completely. It cannot be given up here.";
            return Ok(post.refuse(unprocessable, words));
        }
        Err(_) => return Ok(post.refuse(unprocessable, UNREADABLE)),
    }
    jobs::expire(post.conn, post.arrival.now).await?;
    if jobs::holder(post.conn, id.as_str()).await?.is_some() {
        let words = "A job is working on this tenant. Wait until it has ended.";
        return Ok(post.refuse(unprocessable, words));
    }
    let frame = post.frame();
    let typed = form.abandon.as_deref().unwrap_or_default().trim();
    if typed != id.as_str() {
        let refused = Refused {
            typed: typed.to_owned(),
            typed_error: Some("This is not the tenant's id."),
            ..Refused::default()
        };
        return Ok(page::again(&frame, &port, &tenant, &refused));
    }
    let code = form.code.as_deref();
    let renewed = match fresh_code::check(post.arrival, post.conn, post.session, code).await? {
        Fresh::Yes(id) => id,
        Fresh::No(why) => {
            let refused = Refused {
                typed: typed.to_owned(),
                code_error: Some(why),
                ..Refused::default()
            };
            return Ok(page::again(&frame, &port, &tenant, &refused));
        }
        Fresh::Ended => return Ok(post.signed_out()),
    };
    // "No" only when it is known.
    let no_file = matches!(
        port.admin().database_exists(&stored.database).await,
        Ok(false)
    );
    let file = format!("{}.sqlite", stored.database.as_str());
    let left = if no_file {
        "It had no database file yet.".to_owned()
    } else {
        format!(
            "Its database file {file} was not touched and stays in the tenant's folder. Move or \
             delete it before this id is used again."
        )
    };
    let act = Act {
        actor: &post.session.operator,
        action: "tenant.create.abandon",
        target: id.as_str(),
        detail: if no_file { "no file" } else { &file },
    };
    let work = async {
        let released = port.admin().release(&id).await;
        // It removes nothing when the create has finished since the check above.
        match (released, registry::find(post.conn, id.as_str()).await) {
            (Ok(()), Ok(None)) => Ok(()),
            (_, Err(error)) => {
                audit_log::log_failure("give up a tenant", &error);
                Err(STAYS.to_owned())
            }
            _ => Err(STAYS.to_owned()),
        }
    };
    let done = audited::run(post.conn, post.arrival, act, work).await;
    let response = match done {
        Ok(Ok(())) => {
            for domain in &stored.domains {
                tenant_domains::forget(&id, domain).await;
            }
            let body = layout::notice("The tenant was given up", &left);
            respond::html(StatusCode::OK, body, post.arrival.https)
        }
        Ok(Err(why)) => post.refuse(unprocessable, &why),
        // Answered here, so the browser still gets the session's new id.
        Err(error) => {
            audit_log::log_failure(post.arrival.route.pattern, &error);
            respond::failed(post.arrival.https)
        }
    };
    Ok(match renewed {
        Some(id) => respond::with_session(response, &id),
        None => response,
    })
}
