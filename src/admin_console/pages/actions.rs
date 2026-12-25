//! What can be done with a tenant, on its first page. A part adds its forms by being listed in
//! [`PARTS`] or [`CAREFUL`]; the tenant's state decides what it returns.

use super::parts::{self, Frame};
use super::{action_deletion, action_jobs, action_maintenance, action_status};
use crate::admin_console::html::Html;
use crate::admin_console::registry::TenantRow;
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;

/// The tenant the page shows.
pub(crate) struct Subject<'a> {
    pub(crate) frame: &'a Frame<'a>,
    pub(crate) tenant: &'a TenantRow,
    /// The message of the tenant's own maintenance, when it is on.
    pub(crate) maintenance: Option<Option<String>>,
}

/// One part of the page. An empty piece shows nothing.
type Part = fn(&Subject<'_>) -> laravel::Result<Html>;

/// The panel "Actions", in the order shown.
const PARTS: &[Part] = &[
    action_status::activate,
    action_jobs::part,
    action_maintenance::part,
];

/// Below everything else, each in a panel of its own: what turns visitors away or cannot be taken
/// back. The way to the page of the tenant's deletion is the last.
const CAREFUL: &[Part] = &[action_status::suspend, action_deletion::part];

/// The panel; empty for a viewer, who may do none of this.
pub(crate) fn section(subject: &Subject<'_>) -> laravel::Result<Html> {
    if subject.frame.role < AdminRole::Operator {
        return Ok(Html::default());
    }
    let mut html = Html::default()
        .raw("<section class=\"sheet\" aria-labelledby=\"actions\">")
        .raw("<h2 id=\"actions\">Actions</h2>");
    for part in PARTS {
        html = html.part(part(subject)?);
    }
    Ok(html
        .raw("<details><summary>When other servers follow</summary>")
        .part(parts::paragraph(
            "This server follows a change of status or maintenance at once, other servers within \
             about 30 seconds. An application that puts InitializeTenancy inside middleware of its \
             own registers the same TenantRegistry and MaintenanceCache in the container; without \
             that this server takes as long as the others.",
        ))
        .raw("</details></section>"))
}

/// The panels of [`CAREFUL`]; empty for a viewer.
pub(crate) fn careful(subject: &Subject<'_>) -> laravel::Result<Html> {
    let mut html = Html::default();
    if subject.frame.role >= AdminRole::Operator {
        for part in CAREFUL {
            html = html.part(part(subject)?);
        }
    }
    Ok(html)
}

/// How a form's button looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Look {
    Plain,
    /// The one thing its page is for.
    Main,
    /// For what turns visitors away.
    Danger,
}

/// A form that posts to `path` below the prefix, with the CSRF token. `fields` go before the
/// button, one below the other.
pub(crate) fn form(
    frame: &Frame<'_>,
    path: &str,
    fields: Html,
    button: &'static str,
    look: Look,
) -> Html {
    post(
        frame,
        "<form method=\"post\" action=\"",
        path,
        fields,
        button,
        look,
    )
}

/// [`form`] with its field and its button on one line where there is room.
pub(crate) fn line_form(
    frame: &Frame<'_>,
    path: &str,
    fields: Html,
    button: &'static str,
    look: Look,
) -> Html {
    let open = "<form class=\"line\" method=\"post\" action=\"";
    post(frame, open, path, fields, button, look)
}

fn post(
    frame: &Frame<'_>,
    open: &'static str,
    path: &str,
    fields: Html,
    button: &'static str,
    look: Look,
) -> Html {
    let class = match look {
        Look::Plain => "\">",
        Look::Main => "\" class=\"primary\">",
        Look::Danger => "\" class=\"danger\">",
    };
    Html::default()
        .raw(open)
        .raw(PREFIX)
        .text(path)
        .raw("\"><input type=\"hidden\" name=\"csrf\" value=\"")
        .text(frame.session.csrf.expose())
        .raw("\">")
        .part(fields)
        .raw("<button type=\"submit")
        .raw(class)
        .raw(button)
        .raw("</button></form>")
}

/// One action: its name and a sentence saying what it does, then its forms.
pub(crate) fn group(heading: &'static str, says: &'static str, forms: Html) -> Html {
    let name = Html::default().raw("<h3>").raw(heading).raw("</h3>");
    grouped(name, says, forms)
}

/// [`group`] in a panel of its own. `id` is the heading's.
pub(crate) fn careful_group(
    id: &'static str,
    heading: &'static str,
    says: &'static str,
    forms: Html,
) -> Html {
    let name = Html::default()
        .raw("<h2 id=\"")
        .raw(id)
        .raw("\">")
        .raw(heading)
        .raw("</h2>");
    Html::default()
        .raw("<section class=\"sheet\" aria-labelledby=\"")
        .raw(id)
        .raw("\">")
        .part(grouped(name, says, forms))
        .raw("</section>")
}

fn grouped(name: Html, says: &'static str, forms: Html) -> Html {
    Html::default()
        .raw("<div class=\"group\"><div>")
        .part(name)
        .raw("<p class=\"second\">")
        .raw(says)
        .raw("</p></div><div class=\"forms\">")
        .part(forms)
        .raw("</div></div>")
}

/// A hidden field.
pub(crate) fn hidden(name: &'static str, value: &str) -> Html {
    Html::default()
        .raw("<input type=\"hidden\" name=\"")
        .raw(name)
        .raw("\" value=\"")
        .text(value)
        .raw("\">")
}
