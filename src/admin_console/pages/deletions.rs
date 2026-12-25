//! Every scheduled deletion, the first due first.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::confirm;
use super::deletion::moment;
use super::parts::{self, Frame};
use crate::admin_console::danger;
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::registry::{self, PER_PAGE};
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::store::deletions;

pub(super) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let owner = frame.role == AdminRole::Owner;
    let all = danger::deletion::scheduled().await?;
    let number = params::page(&frame.arrival.query);
    let (total, size) = (all.len(), usize::try_from(PER_PAGE).unwrap_or(50));
    let before = usize::try_from(number.saturating_sub(1))
        .unwrap_or(usize::MAX)
        .saturating_mul(size);
    let shown: Vec<_> = all.into_iter().skip(before).take(size).collect();
    let ids: Vec<String> = shown.iter().map(|entry| entry.id.to_string()).collect();
    let tenants = registry::by_ids(conn, &ids).await?;
    let reasons = deletions::for_ids(conn, &ids).await?;

    let now = u64::try_from(frame.arrival.now).unwrap_or_default();
    let mut rows = Html::default();
    for entry in &shown {
        let id = entry.id.as_str();
        let mut when = parts::moment(&moment(entry.purge_after));
        if entry.purge_after <= now {
            when = when.raw(" ").part(parts::quiet("due now"));
        }
        let reason = reasons.get(id).filter(|row| row.is_of(entry.purge_after));
        let (why, who) = reason.map_or_else(
            || (parts::quiet("\u{2013}"), parts::quiet("\u{2013}")),
            |row| (parts::text(&row.reason), parts::text(&row.actor)),
        );
        let status = tenants.get(id).map_or_else(
            || parts::quiet("Not in the list of tenants"),
            |tenant| parts::status(&tenant.status),
        );
        let mut cells = vec![parts::tenant_link(id), status, when, why, who];
        if owner {
            cells.push(open(id));
        }
        rows = rows.part(parts::row(cells));
    }
    let mut content = if total == 0 {
        parts::paragraph("No deletion is scheduled.")
    } else {
        let headers: &[&str] = &["Tenant", "Status", "On or after", "Reason", "By", "Cancel"];
        let columns = if owner { headers } else { &headers[..5] };
        parts::paragraph("Nothing is deleted by the clock alone: an owner starts it.")
            .part(parts::table("Scheduled deletions", columns, rows))
            .part(parts::pager(
                "deletions",
                None,
                number,
                total as u64,
                PER_PAGE,
            ))
    };
    if owner && total > 0 {
        content = content.part(confirm::link("/deletions/purge", "See what is due now"));
    }
    Ok(frame.answer(StatusCode::OK, "deletions", "Deletions", content))
}

fn open(id: &str) -> Html {
    Html::default()
        .raw("<a href=\"")
        .raw(PREFIX)
        .text(&format!("/tenants/{}/deletion", params::encode(id)))
        .raw("\">Cancel</a>")
}
