//! The audit log, newest first, for owners.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::parts::{self, Frame};
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::store::audit::{self, PAGE_SIZE};

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let query = &frame.arrival.query;
    let target = params::get(query, "target");
    let actor = params::get(query, "actor");
    let before = params::get(query, "before").and_then(|v| v.parse::<i64>().ok());
    let records = audit::page(conn, before, target.as_deref(), actor.as_deref()).await?;

    let mut content = Html::default()
        .raw("<form class=\"search\" method=\"get\" action=\"")
        .raw(PREFIX)
        .raw("/audit\"><div><label for=\"target\">Target</label>")
        .raw("<input id=\"target\" name=\"target\" maxlength=\"100\" value=\"")
        .text(target.as_deref().unwrap_or_default())
        .raw("\"></div><div><label for=\"actor\">Operator</label>")
        .raw("<input id=\"actor\" name=\"actor\" maxlength=\"100\" value=\"")
        .text(actor.as_deref().unwrap_or_default())
        .raw("\"></div><button type=\"submit\">Filter</button></form>");
    let mut rows = Html::default();
    for record in &records {
        rows = rows.part(parts::row([
            parts::moment(&format::time(record.at)),
            parts::text(&record.actor),
            parts::text(&record.ip),
            parts::text(&record.action),
            parts::text(&record.target),
            parts::text(&record.outcome),
            parts::text(&record.detail),
        ]));
    }
    content = if records.is_empty() {
        content.part(parts::paragraph("No entry matches."))
    } else {
        content.part(parts::table(
            "Audit log",
            &[
                "When", "Who", "Address", "Action", "Target", "Outcome", "Detail",
            ],
            rows,
        ))
    };
    if let Some(last) = records.last()
        && u64::try_from(records.len()).is_ok_and(|n| n == PAGE_SIZE)
    {
        let mut next = format!("?before={}", last.id);
        for (name, value) in [("target", &target), ("actor", &actor)] {
            if let Some(value) = value {
                next.push_str(&format!("&{name}={}", params::encode(value)));
            }
        }
        content = content
            .raw("<nav class=\"pager\" aria-label=\"Pages\"><a href=\"")
            .raw(PREFIX)
            .raw("/audit")
            .text(&next)
            .raw("\">Older entries</a></nav>");
    }
    Ok(frame.answer(StatusCode::OK, "audit", "Audit", content))
}
