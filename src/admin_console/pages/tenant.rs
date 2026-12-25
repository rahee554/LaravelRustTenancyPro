//! The first page of one tenant: what the registry holds and the last check found, then what can be
//! done. It opens no tenant database, so a dead one cannot slow it down.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::{self, Subject};
use super::parts::{self, Frame};
use super::site_link::SiteLinks;
use super::tenant_details;
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::registry::{self, TenantRow};
use crate::admin_console::role::AdminRole;
use crate::admin_console::store::{facts, suspensions};

/// A maintenance row: scope, message and start.
type Maintenance = (String, Option<String>, i64);

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let id = frame.arrival.param.as_deref().unwrap_or_default();
    let Some(tenant) = registry::find(conn, id).await? else {
        return Ok(parts::no_tenant(frame));
    };
    let maintenance = registry::maintenance(conn, &tenant.id).await?;
    let mut content = Html::default()
        .raw("<div class=\"sheet\">")
        .part(suspension(frame.arrival.now, conn, &tenant).await?)
        .part(summary(frame.arrival.now, conn, &tenant, &maintenance).await?)
        .raw("</div>");
    let own = maintenance.into_iter().find(|(scope, ..)| scope != "all");
    let subject = Subject {
        frame,
        tenant: &tenant,
        maintenance: own.map(|(_, message, _)| message),
    };
    content = content.part(actions::section(&subject)?);
    if frame.role == AdminRole::Owner {
        let details = tenant_details::section(frame, &tenant, &Default::default()).await?;
        content = content.part(details);
    }
    content = content.part(actions::careful(&subject)?);
    Ok(frame.panels(StatusCode::OK, "tenants", "Overview", content))
}

/// Who suspended the tenant and why, when that was done here.
async fn suspension(now: i64, conn: &Connection, tenant: &TenantRow) -> laravel::Result<Html> {
    if tenant.status != "suspended" {
        return Ok(Html::default());
    }
    let Some(row) = suspensions::find(conn, &tenant.id).await? else {
        return Ok(Html::default());
    };
    let seen = if row.show_visitors {
        "Visitors see this reason."
    } else {
        "Visitors do not see it."
    };
    let words = format!(
        "Suspended by {} {}: {}. {seen}",
        row.actor,
        format::age(now, row.created_at),
        row.reason.trim_end_matches('.')
    );
    Ok(Html::default()
        .raw("<p class=\"notice\">")
        .text(&words)
        .raw("</p>"))
}

async fn summary(
    now: i64,
    conn: &Connection,
    tenant: &TenantRow,
    maintenance: &[Maintenance],
) -> laravel::Result<Html> {
    let domains = registry::domains(conn, std::slice::from_ref(&tenant.id)).await?;
    let stored = domains.get(&tenant.id).map_or(&[][..], Vec::as_slice);
    let (domains, _) = SiteLinks::load()
        .await?
        .some(&tenant.id, stored, usize::MAX);
    let deletion = registry::deletion(conn, &tenant.id).await?.map_or_else(
        || "Not scheduled".to_owned(),
        |at| format!("On or after {}", format::time(at)),
    );
    let last = parts::checked(facts::find(conn, &tenant.id).await?.as_ref(), now);
    let or_none = |value: Option<&str>| parts::text(value.unwrap_or("None"));
    Ok(parts::facts([
        ("Name", or_none(tenant.name.as_deref())),
        ("Status", parts::status(&tenant.status)),
        ("Domains", domains),
        ("Engine", last.engine),
        (
            "Database",
            parts::text(tenant.database.as_deref().unwrap_or("Not set")),
        ),
        ("Size", last.size),
        ("Pending migrations", last.pending),
        (
            "Maintenance",
            parts::text(&maintenance_words(now, maintenance)),
        ),
        ("Deletion", parts::text(&deletion)),
        ("Checked", last.checked),
    ]))
}

fn maintenance_words(now: i64, rows: &[Maintenance]) -> String {
    if rows.is_empty() {
        return "Off".to_owned();
    }
    let lines: Vec<String> = rows
        .iter()
        .map(|(scope, message, started)| {
            let who = if scope == "all" {
                "all tenants"
            } else {
                "this tenant"
            };
            let since = format::age(now, *started);
            match message {
                Some(message) => format!("On for {who}, started {since}: {message}"),
                None => format!("On for {who}, started {since}"),
            }
        })
        .collect();
    lines.join("; ")
}
