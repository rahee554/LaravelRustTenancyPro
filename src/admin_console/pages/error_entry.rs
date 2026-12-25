//! One entry of the error log, with the button that solves it.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::{Look, form, hidden};
use super::errors::{label, owner};
use super::parts::{self, Frame};
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::role::AdminRole;
use crate::errorlog::store;

/// `/errors/{error}`.
pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let id = frame
        .arrival
        .param
        .as_deref()
        .and_then(|value| value.parse::<i64>().ok());
    let found = match id {
        Some(id) => store::find(conn, id).await?,
        None => None,
    };
    let Some(entry) = found else {
        let content = parts::paragraph("There is no such error.");
        return Ok(frame.answer(StatusCode::NOT_FOUND, "errors", "Not found", content));
    };
    let solved = match (entry.solved_at, entry.solved_by.as_deref()) {
        (Some(at), by) => format!("solved by {} on {}", by.unwrap_or("?"), format::time(at)),
        _ => "open".to_owned(),
    };
    let mut list = Html::default()
        .raw("<dl><dt>Tenant</dt><dd>")
        .part(owner(&entry.tenant))
        .raw("</dd>");
    for (term, value) in [
        ("Kind", label(&entry)),
        ("Type", entry.error_type.as_str()),
        ("Message", entry.message.as_str()),
        ("Where", entry.place.as_str()),
        ("First seen", format::time(entry.first_at).as_str()),
        ("Last seen", format::time(entry.last_at).as_str()),
        ("Count", entry.hits.to_string().as_str()),
        ("State", solved.as_str()),
    ] {
        list = list
            .raw("<dt>")
            .raw(term)
            .raw("</dt><dd>")
            .text(value)
            .raw("</dd>");
    }
    let mut content = list.raw("</dl>").part(parts::paragraph(
        "Only listed words of a message are kept; `…` stands for the rest. The full error is in \
         the server's log.",
    ));
    if frame.role >= AdminRole::Operator {
        let (to, button) = match entry.solved_at {
            Some(_) => ("0", "Open again"),
            None => ("1", "Mark as solved"),
        };
        let path = format!("/errors/{}/solve", entry.id);
        content = content.part(form(
            frame,
            &path,
            hidden("solved", to),
            button,
            Look::Plain,
        ));
    }
    Ok(frame.answer(StatusCode::OK, "errors", "Error", content))
}
