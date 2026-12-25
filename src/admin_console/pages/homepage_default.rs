//! What a new tenant starts with, and the switch on the create form.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::hidden;
use super::parts::{self, Frame};
use crate::admin_console::homepage::{BY_APPLICATION, managed_by_application};
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::store::defaults;

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let mut content = Html::default();
    if managed_by_application().await? {
        content = content.part(parts::paragraph(BY_APPLICATION));
    } else {
        if params::get(&frame.arrival.query, "saved").is_some() {
            content = content.part(parts::paragraph("Saved."));
        }
        let on = defaults::is_on(conn, defaults::NEW_HOMEPAGE).await?;
        content = content
            .raw("<form method=\"post\" action=\"")
            .raw(PREFIX)
            .raw("/homepage-default\">")
            .part(hidden("csrf", frame.session.csrf.expose()))
            .part(switch(on))
            .raw("<p><button type=\"submit\">Save</button></p></form>")
            .part(parts::paragraph(
                "Its starting title is the tenant's name, or its id without one. Tenants that \
                 exist already are not changed.",
            ));
    }
    let title = "Homepage of new tenants";
    Ok(frame.answer(StatusCode::OK, "tenants", title, content))
}

/// The way here, for owners.
pub(super) fn link() -> Html {
    Html::default()
        .raw("<p><a href=\"")
        .raw(PREFIX)
        .raw("/homepage-default\">What new tenants start with</a></p>")
}

/// The checkbox `homepage`.
pub(super) fn switch(on: bool) -> Html {
    let html =
        Html::default().raw("<label><input type=\"checkbox\" name=\"homepage\" value=\"on\"");
    let html = if on { html.raw(" checked") } else { html };
    html.raw("> New tenant starts with its homepage on</label>")
}
