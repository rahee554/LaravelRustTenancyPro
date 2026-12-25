//! `POST /tenants/new`: checks the form, asks for a fresh code, then starts one job however
//! often the form is sent.

use laravel::http::{Request, Response, StatusCode};

use super::Post;
use crate::admin_console::audit_log;
use crate::admin_console::auth::csrf;
use crate::admin_console::auth::fresh_code::{self, Fresh};
use crate::admin_console::jobs::{self, JobKind, NewRun, Started};
use crate::admin_console::module_view;
use crate::admin_console::new_tenant::{Typed, checks};
use crate::admin_console::pages::new_tenant as page;
use crate::admin_console::respond;
use crate::admin_console::store::jobs as store;
use crate::admin_console::tenant_port::{self, tenant_port};
use crate::ops::tenant_start::known_type;

#[laravel::input]
struct NewTenantForm {
    request: Option<String>,
    id: Option<String>,
    name: Option<String>,
    domain: Option<String>,
    server: Option<String>,
    homepage: Option<String>,
    code: Option<String>,
    tenant_type: Option<String>,
    choose_modules: Option<String>,
    modules: Option<Vec<String>>,
}

fn text(value: Option<String>) -> String {
    value.unwrap_or_default().trim().to_owned()
}

pub(super) async fn submit(post: &Post<'_>, request: &mut Request) -> laravel::Result<Response> {
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    let incomplete = "The form was not complete.";
    let Some(form) = csrf::form::<NewTenantForm>(request).await else {
        return Ok(post.refuse(unprocessable, incomplete));
    };
    let Some(key) = form.request.filter(|key| jobs::is_request_key(key)) else {
        return Ok(post.refuse(unprocessable, incomplete));
    };
    // Sent before: by now the id exists, so the checks below would refuse it.
    if let Some(id) = store::by_request(post.conn, &key).await? {
        return Ok(post.go(&format!("/tenants/new/{id}")));
    }
    let Some(port) = tenant_port().await? else {
        return Ok(post.refuse(unprocessable, tenant_port::NONE));
    };
    let typed = Typed {
        id: text(form.id),
        name: text(form.name),
        domain: text(form.domain),
        server: text(form.server),
        tenant_type: text(form.tenant_type),
        modules: form
            .choose_modules
            .is_some()
            .then(|| form.modules.unwrap_or_default()),
        homepage: form.homepage.is_some(),
    };
    let (typed, mut errors) = checks::check(post.conn, &port, typed).await?;
    if !module_view::known(typed.modules.as_deref()).await? {
        return Ok(post.refuse(unprocessable, "Choose modules from the list."));
    }
    // Before the form is shown again: it looks the type up.
    if let Some(key) = typed.tenant_type()
        && known_type(key).await.is_err()
    {
        return Ok(post.refuse(unprocessable, "Choose a type from the list."));
    }
    let frame = post.frame();
    if errors.first().is_some() {
        return page::again(&frame, &typed, &errors).await;
    }
    // Last, so a mistake above does not use the code up.
    let code = form.code.as_deref();
    let renewed = match fresh_code::check(post.arrival, post.conn, post.session, code).await? {
        Fresh::Yes(id) => id,
        Fresh::No(why) => {
            // The other of two submits sent at once may have used the code.
            if let Some(id) = store::by_request(post.conn, &key).await? {
                return Ok(post.go(&format!("/tenants/new/{id}")));
            }
            errors.code = Some(why.to_owned());
            return page::again(&frame, &typed, &errors).await;
        }
        Fresh::Ended => return Ok(post.signed_out()),
    };
    let new = NewRun {
        kind: JobKind::Create,
        targets: std::slice::from_ref(&typed.id),
        options: typed.options(),
        stop_on_failure: false,
        request_key: &key,
    };
    let started = jobs::start(post.conn, post.arrival, &post.session.operator, new).await;
    let response = match started {
        Ok(Started::New(id) | Started::Same(id)) => post.go(&format!("/tenants/new/{id}")),
        Ok(Started::Busy(id)) => post.go(&format!("/jobs/{id}?busy=1")),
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
