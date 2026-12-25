//! The "New tenant" form. It asks for no password and offers only servers that are registered,
//! trusted and of a configured engine.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::{Look, form, hidden};
use super::field::{self, Field, described, hint, problem};
use super::new_tenant_type::{self, Asked};
use super::parts::{self, Frame};
use crate::admin_console::auth::fresh_code::{self, Need};
use crate::admin_console::html::Html;
use crate::admin_console::jobs;
use crate::admin_console::module_view;
use crate::admin_console::new_tenant::checks::Errors;
use crate::admin_console::new_tenant::servers::{self, Offered};
use crate::admin_console::new_tenant::{LONGEST, Typed};
use crate::admin_console::store::defaults;
use crate::admin_console::tenant_port::{self, tenant_port};

// The `maxlength` of the name and domain fields below.
const _: () = assert!(LONGEST == 100);

/// The empty form.
pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let modules = module_view::registered().await?;
    let catalog = modules.as_ref().map(|modules| modules.catalog());
    let tenant_type = match new_tenant_type::asked(catalog, &frame.arrival.query) {
        Asked::Type(key) => key,
        Asked::Nothing => {
            let content = catalog.map_or_else(Html::default, new_tenant_type::chooser);
            return Ok(answer(frame, StatusCode::OK, content));
        }
    };
    let typed = Typed {
        homepage: defaults::is_on(conn, defaults::NEW_HOMEPAGE).await?,
        tenant_type,
        ..Typed::default()
    };
    let content = content(frame, &typed, &Errors::default()).await?;
    Ok(answer(frame, StatusCode::OK, content))
}

/// The form again after a refusal, with what was typed.
pub(crate) async fn again(
    frame: &Frame<'_>,
    typed: &Typed,
    errors: &Errors,
) -> laravel::Result<Response> {
    let content = Html::default()
        .raw("<p class=\"message\" role=\"alert\">")
        .raw("Nothing was created. Correct what is marked below and send the form again.</p>")
        .part(content(frame, typed, errors).await?);
    Ok(answer(frame, StatusCode::UNPROCESSABLE_ENTITY, content))
}

fn answer(frame: &Frame<'_>, status: StatusCode, content: Html) -> Response {
    frame.answer(status, "tenants", "New tenant", content)
}

/// The form, or why there is none.
pub(super) async fn content(
    frame: &Frame<'_>,
    typed: &Typed,
    errors: &Errors,
) -> laravel::Result<Html> {
    let Some(port) = tenant_port().await? else {
        return Ok(parts::paragraph(tenant_port::NONE));
    };
    let offered = servers::offered(&port).await?;
    let boxes = super::module_boxes::html(typed.modules.as_deref(), &typed.tenant_type).await?;
    let boxes = new_tenant_type::chosen(&typed.tenant_type)
        .await?
        .part(boxes);
    let fields = fields(frame, typed, errors, &offered)?.part(boxes);
    Ok(parts::paragraph(
        "The server makes the database and its login, so there is no password to enter. The tenant \
         stays inactive until you activate it.",
    )
    .part(form(
        frame,
        "/tenants/new",
        fields,
        "Create tenant",
        Look::Main,
    ))
    .part(super::homepage_default::link()))
}

fn fields(
    frame: &Frame<'_>,
    typed: &Typed,
    errors: &Errors,
    offered: &Offered,
) -> laravel::Result<Html> {
    let id = Field {
        name: "id",
        label: "Id",
        hint: "Small letters, digits, - and _. It cannot be changed later.",
        attributes: " maxlength=\"64\" autocomplete=\"off\" autocapitalize=\"none\" \
                     spellcheck=\"false\" required",
        value: &typed.id,
        error: errors.id.as_deref(),
    };
    let name = Field {
        name: "name",
        label: "Name (optional)",
        hint: "What people call this tenant.",
        attributes: " maxlength=\"100\" autocomplete=\"off\"",
        value: &typed.name,
        error: errors.name.as_deref(),
    };
    let domain = Field {
        name: "domain",
        label: "First domain",
        hint: "Such as shop.example.com, without https://.",
        attributes: " maxlength=\"100\" autocomplete=\"off\" autocapitalize=\"none\" \
                     spellcheck=\"false\" required",
        value: &typed.domain,
        error: errors.domain.as_deref(),
    };
    let html = hidden("request", &jobs::request_key()?)
        .part(id.html())
        .part(name.html())
        .part(domain.html())
        .part(server(typed, errors.server.as_deref(), offered))
        .part(super::homepage_default::switch(typed.homepage));
    Ok(match fresh_code::need(frame.session, frame.arrival.now) {
        Need::Nothing => html,
        Need::Code => html.part(field::code(errors.code.as_deref())),
        Need::SignIn => html.part(parts::paragraph(
            "You signed in more than five minutes ago. Sign out and in again to create a tenant.",
        )),
    })
}

/// Only shown when there is something to choose.
fn server(typed: &Typed, error: Option<&str>, offered: &Offered) -> Html {
    if offered.unreadable {
        return parts::paragraph(
            "The registered servers could not be read, so the tenant goes to the application's \
             default server.",
        );
    }
    if offered.choices.is_empty() {
        return problem("server", error);
    }
    let mut html = Html::default()
        .raw("<div class=\"field\"><label for=\"server\">Database server</label><select id=\"server\" name=\"server\"")
        .part(described("server", error))
        .raw("><option value=\"\">The application's default server</option>");
    for choice in &offered.choices {
        html = html.raw("<option value=\"").text(&choice.name).raw("\"");
        if choice.name == typed.server {
            html = html.raw(" selected");
        }
        html = html
            .raw(">")
            .text(&choice.name)
            .raw(" (")
            .raw(choice.engine)
            .raw(")</option>");
    }
    html.raw("</select>")
        .part(hint(
            "server",
            "Its engine is the tenant's. It is checked before anything is made.",
        ))
        .part(problem("server", error))
        .raw("</div>")
}
