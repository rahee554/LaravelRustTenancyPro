//! What a tenant's page says while its creation is unfinished: how to go on and how to give it up.

use laravel::http::{Response, StatusCode};

use super::actions::{Look, form};
use super::field::{self, Field};
use super::parts::{self, Frame};
use crate::admin_console::auth::fresh_code::{self, Need};
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::registry::TenantRow;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::tenant_port::TenantPort;
use crate::ops::admin::give_up_command;

/// What a refused form held and why it was refused. Empty when the page is first shown.
#[derive(Debug, Default)]
pub(crate) struct Refused {
    pub(crate) typed: String,
    pub(crate) typed_error: Option<&'static str>,
    pub(crate) code_error: Option<&'static str>,
}

pub(super) fn section(frame: &Frame<'_>, port: &TenantPort, id: &str, refused: &Refused) -> Html {
    let html = Html::default()
        .raw("<p>Creating this tenant did not finish. To go on, enter the same id and domain ")
        .raw("under <a href=\"")
        .raw(PREFIX)
        .raw("/tenants/new\">New tenant</a>.</p>");
    html.part(if port.has_commands() {
        parts::paragraph(&format!(
            "To give it up, run `{}` on the server.",
            give_up_command(id)
        ))
    } else {
        give_up(frame, id, refused)
    })
}

/// For SQLite tenants of an application that registers no `TenantAdmin`: `tenant:drop` needs one.
fn give_up(frame: &Frame<'_>, id: &str, refused: &Refused) -> Html {
    let typed = Field {
        name: "abandon",
        label: "Type the tenant's id to give it up",
        hint: "This removes the tenant and its domains from the list. A database file it already \
               has stays.",
        attributes: " maxlength=\"64\" autocomplete=\"off\" autocapitalize=\"none\" \
                     spellcheck=\"false\" required",
        value: &refused.typed,
        error: refused.typed_error,
    };
    let fields = match fresh_code::need(frame.session, frame.arrival.now) {
        Need::Nothing => typed.html(),
        Need::Code => typed.html().part(field::code(refused.code_error)),
        Need::SignIn => {
            return parts::paragraph(
                "You signed in more than five minutes ago. Sign out and in again to give it up.",
            );
        }
    };
    let to = format!("/tenants/{id}/abandon");
    form(frame, &to, fields, "Give up this tenant", Look::Danger)
}

/// The form alone after a refusal, with what was typed.
pub(crate) fn again(
    frame: &Frame<'_>,
    port: &TenantPort,
    tenant: &TenantRow,
    refused: &Refused,
) -> Response {
    let content = Html::default()
        .raw("<p class=\"message\" role=\"alert\">Nothing was changed. Correct what is marked ")
        .raw("below.</p><section class=\"fields\">")
        .part(section(frame, port, &tenant.id, refused))
        .raw("</section><p><a href=\"")
        .raw(PREFIX)
        .raw("/tenants/")
        .text(&params::encode(&tenant.id))
        .raw("\">Back to the tenant</a></p>");
    let status = StatusCode::UNPROCESSABLE_ENTITY;
    frame.answer(status, "tenants", &tenant.id, content)
}
