//! The dry run of the purge, and the form that carries out exactly what it shows.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::confirm::{self, Danger};
use super::deletion::moment;
use super::parts::{self, Frame};
use crate::admin_console::danger;
use crate::admin_console::html::Html;
use crate::admin_console::tenant_port::{self, tenant_port};

const TITLE: &str = "Delete what is due";

pub(super) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let Some(port) = tenant_port().await? else {
        let content = parts::paragraph(tenant_port::NONE);
        return Ok(frame.answer(StatusCode::OK, "deletions", TITLE, content));
    };
    let now = u64::try_from(frame.arrival.now).unwrap_or_default();
    let plan = danger::purge::plan(conn, port.admin(), now).await?;
    let mut content = confirm::changed(frame);
    if plan.due.is_empty() {
        content = content.part(parts::paragraph("No tenant is due to be deleted."));
    } else {
        let mut rows = Html::default();
        for due in &plan.due {
            rows = rows.part(parts::row([
                parts::tenant_link(&due.tenant.id),
                parts::text(due.tenant.name.as_deref().unwrap_or("None")),
                parts::status(&due.tenant.status),
                parts::text(due.tenant.database.as_deref().unwrap_or("Not set")),
                parts::moment(&moment(due.purge_after)),
            ]));
        }
        let words = format!("Tenants to be deleted: {}.", plan.due.len());
        content = content.part(parts::paragraph(&words)).part(parts::table(
            "Tenants to be deleted",
            &["Tenant", "Name", "Status", "Database", "Due since"],
            rows,
        ));
        if plan.more > 0 {
            let words = format!("{} more are due. They come after these.", plan.more);
            content = content.part(parts::paragraph(&words));
        }
    }
    if !plan.skipped.is_empty() {
        content = content
            .part(parts::paragraph("Due by the clock, but left alone:"))
            .part(confirm::list(plan.skipped.iter().map(String::as_str)));
    }
    if !plan.due.is_empty() {
        let action = Danger {
            path: "/deletions/purge",
            word: "purge",
            seen: &plan.seen,
            fields: Html::default(),
            button: "Delete these tenants",
        };
        let mut says = vec![
            "Each tenant's database, domains and record are deleted. This cannot be undone.",
            "A backup of the database and the files is written before each one. A tenant whose \
             backup fails is not deleted.",
            "Backup files stay on this server. The tenant's other files on it are removed when the \
             backup holds them. Files on S3 are in no backup and are not removed.",
        ];
        says.extend(confirm::left_out());
        content = content
            .part(confirm::list(says))
            .part(confirm::danger(frame, action)?);
    }
    let content = content.part(confirm::link("/deletions", "All scheduled deletions"));
    Ok(frame.answer(StatusCode::OK, "deletions", TITLE, content))
}
