//! Scheduling the deletion of one tenant, or cancelling it.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::{Look, form};
use super::confirm::{self, Danger};
use super::field::Field;
use super::parts::{self, Frame};
use crate::admin_console::danger::{self, deletion::Plan};
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::registry;
use crate::admin_console::store::deletions;
use crate::admin_console::tenant_port::{self, tenant_port};
use crate::ops::delete::DEFAULT_GRACE_DAYS;

pub(super) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let id = frame.arrival.param.as_deref().unwrap_or_default();
    let Some(tenant) = registry::find(conn, id).await? else {
        return Ok(parts::no_tenant(frame));
    };
    let Some(port) = tenant_port().await? else {
        let content = parts::paragraph(tenant_port::NONE);
        return Ok(frame.answer(StatusCode::OK, "tenants", "Deletion", content));
    };
    let plan = danger::deletion::plan(port.admin(), tenant).await?;
    let content = confirm::changed(frame);
    let content = content.part(match plan.scheduled {
        Some(at) => scheduled(frame, conn, &plan, at).await?,
        None => not_scheduled(frame, &plan)?,
    });
    let content = content.part(confirm::link("/deletions", "All scheduled deletions"));
    Ok(frame.answer(StatusCode::OK, "tenants", "Deletion", content))
}

async fn scheduled(
    frame: &Frame<'_>,
    conn: &Connection,
    plan: &Plan,
    at: u64,
) -> laravel::Result<Html> {
    let id = &plan.tenant.id;
    let reason = deletions::find(conn, id, at).await?;
    let mut facts = vec![
        ("Tenant", parts::text(id)),
        ("Status", parts::status(&plan.tenant.status)),
        ("On or after", parts::moment(&moment(at))),
    ];
    if let Some(row) = reason {
        facts.push(("Reason", parts::text(&row.reason)));
        facts.push(("Scheduled by", parts::text(&row.actor)));
        facts.push((
            "Scheduled",
            parts::text(&format::age(frame.arrival.now, row.created_at)),
        ));
    }
    let path = format!("/tenants/{}/deletion/cancel", params::encode(id));
    Ok(parts::heading("Deletion is scheduled")
        .part(parts::facts(facts))
        .part(parts::paragraph(
            "Nothing has been deleted yet. Activating the tenant cancels this too.",
        ))
        .part(form(
            frame,
            &path,
            confirm::typed(id),
            "Cancel the deletion",
            Look::Plain,
        )))
}

fn not_scheduled(frame: &Frame<'_>, plan: &Plan) -> laravel::Result<Html> {
    let id = &plan.tenant.id;
    let html = parts::heading("Schedule the deletion")
        .part(parts::facts([
            ("Tenant", parts::text(id)),
            (
                "Name",
                parts::text(plan.tenant.name.as_deref().unwrap_or("None")),
            ),
            ("Status", parts::status(&plan.tenant.status)),
            (
                "Database",
                parts::text(plan.tenant.database.as_deref().unwrap_or("Not set")),
            ),
        ]))
        .part(confirm::list([
            "Nothing is deleted now. The deletion can be cancelled until it is carried out.",
            "After the days below an owner can delete the tenant: its database, its domains and \
             its record. A backup of its database and its files is written right before. Files on S3 are in no backup.",
        ]));
    if let Some(why) = plan.blocked {
        return Ok(html.part(parts::paragraph(why)));
    }
    let days = Field {
        name: "days",
        label: "Days to wait",
        hint: "From 1 to 3650.",
        attributes: " inputmode=\"numeric\" pattern=\"[0-9]{1,4}\" maxlength=\"4\" \
                     autocomplete=\"off\" required",
        value: &DEFAULT_GRACE_DAYS.to_string(),
        error: None,
    };
    let reason = Field {
        name: "reason",
        label: "Reason",
        hint: "Only operators see it.",
        attributes: " maxlength=\"500\" autocomplete=\"off\" required",
        value: "",
        error: None,
    };
    let action = Danger {
        path: &format!("/tenants/{}/deletion", params::encode(id)),
        word: id,
        seen: &plan.seen,
        fields: days.html().part(reason.html()),
        button: "Schedule the deletion",
    };
    Ok(html.part(confirm::danger(frame, action)?))
}

/// A purge time in the words of the pages.
pub(super) fn moment(at: u64) -> String {
    format::time(i64::try_from(at).unwrap_or(i64::MAX))
}
