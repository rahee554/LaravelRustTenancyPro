//! What has run and what waits: the central database now, the tenants from their last check.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::confirm;
use super::parts::{self, Frame};
use crate::admin_console::checker::{self, Migrations};
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::registry::{self, PER_PAGE};
use crate::admin_console::role::AdminRole;
use crate::admin_console::store::facts;
use crate::plan::Target;

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let number = params::page(&frame.arrival.query);
    let central = checker::migrations(&Target::Central).await;
    let (tenants, total) = registry::page(conn, None, number).await?;
    let ids: Vec<String> = tenants.iter().map(|tenant| tenant.id.clone()).collect();
    let known = facts::for_ids(conn, &ids).await?;

    let pending = central
        .as_ref()
        .is_some_and(|found| !found.pending.is_empty());
    let run = if pending && frame.role == AdminRole::Owner {
        confirm::link("/migrations/central", "Run the pending central migrations")
    } else {
        Html::default()
    };
    let mut content = parts::heading("Central database")
        .part(lists(central.as_ref()))
        .part(run)
        .part(parts::heading("Tenants"));
    let mut rows = Html::default();
    for tenant in &tenants {
        let facts = known.get(&tenant.id);
        let pending = match facts.and_then(|f| f.pending) {
            Some(0) => parts::text("None"),
            Some(count) => parts::text(&count.to_string()),
            None => parts::quiet("\u{2013}"),
        };
        let checked = facts.map_or_else(
            || "Never".to_owned(),
            |f| format::age(frame.arrival.now, f.checked_at),
        );
        rows = rows.part(parts::row([
            parts::tenant_link(&tenant.id),
            parts::status(&tenant.status),
            pending,
            parts::text(&checked),
        ]));
    }
    content = if tenants.is_empty() {
        content.part(parts::paragraph("There are no tenants to show."))
    } else {
        content
            .part(parts::paragraph(
                "Counts come from the last check. Run `tenancy:admin-check` to check again.",
            ))
            .part(parts::table(
                "Pending migrations by tenant",
                &["Tenant", "Status", "Pending", "Checked"],
                rows,
            ))
    };
    content = content.part(parts::pager("migrations", None, number, total, PER_PAGE));
    Ok(frame.answer(StatusCode::OK, "migrations", "Migrations", content))
}

/// The names that wait, run and are no longer known.
pub(crate) fn lists(found: Option<&Migrations>) -> Html {
    let Some(found) = found else {
        return parts::paragraph("Migrations could not be read.");
    };
    let mut html = if found.pending.is_empty() {
        parts::paragraph("Nothing is pending.")
    } else {
        names("Pending", &found.pending, true)
    };
    if !found.applied.is_empty() {
        html = html.part(names("Applied", &found.applied, false));
    }
    if !found.orphaned.is_empty() {
        html = html.part(names("Recorded but not in the code", &found.orphaned, true));
    }
    html
}

fn names(label: &'static str, names: &[String], open: bool) -> Html {
    let mut html = Html::default()
        .raw(if open { "<details open>" } else { "<details>" })
        .raw("<summary>")
        .raw(label)
        .raw(" (")
        .text(&names.len().to_string())
        .raw(")</summary><ul>");
    for name in names {
        html = html.raw("<li>").text(name).raw("</li>");
    }
    html.raw("</ul></details>")
}
