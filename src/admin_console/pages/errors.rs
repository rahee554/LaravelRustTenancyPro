//! The error log: all of it, or one tenant's.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::parts::{self, Frame};
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::registry;
use crate::admin_console::routes::PREFIX;
use crate::errorlog::settings::ErrorLogSettings;
use crate::errorlog::store::{self, Entry, Filter, PAGE_SIZE};
use crate::errorlog::{self, ErrorKind};
use crate::tenant::TenantId;

/// The query value that asks for central; no tenant id holds `@`.
const CENTRAL: &str = "@central";

/// What a page says instead of a list before `migrate` ran.
pub(super) const NOT_MIGRATED: &str = "The table `tenancy_error_log` is missing, or this \
     login may not read it: run `migrate`.";

/// What a page says while nothing is recorded.
pub(super) const OFF: &str =
    "The error log is off: `TENANCY_PRO_ERROR_LOG=false`. Nothing new is recorded.";

/// Removes old entries, as a view does for jobs, so they leave also when nothing new fails.
async fn expire(conn: &Connection, now: i64) -> laravel::Result<()> {
    let days = laravel::config().section::<ErrorLogSettings>().days();
    store::expire(conn, now, days).await
}

/// `/errors`.
pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    if !store::ready(conn).await? {
        let content = parts::paragraph(NOT_MIGRATED);
        return Ok(frame.answer(StatusCode::OK, "errors", "Errors", content));
    }
    expire(conn, frame.arrival.now).await?;
    let query = &frame.arrival.query;
    // Anything else is no tenant: it is neither searched for nor shown back.
    let tenant = params::get(query, "tenant")
        .filter(|value| value == CENTRAL || TenantId::new(value.as_str()).is_ok());
    let kind = params::get(query, "kind")
        .and_then(|value| ErrorKind::parse(&value))
        .map(ErrorKind::as_str);
    let state =
        params::get(query, "state").filter(|state| matches!(state.as_str(), "open" | "solved"));
    let days = params::get(query, "days")
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|days| [1, 7, 30].contains(days));
    let filter = Filter {
        tenant: tenant
            .clone()
            .map(|id| if id == CENTRAL { String::new() } else { id }),
        kind,
        solved: state.as_deref().map(|state| state == "solved"),
        since: days.map(|days| frame.arrival.now - days * 86_400),
    };
    let mut keep = String::new();
    let days_text = days.map(|d| d.to_string());
    for (name, value) in [
        ("tenant", tenant.as_deref()),
        ("kind", kind),
        ("state", state.as_deref()),
        ("days", days_text.as_deref()),
    ] {
        if let Some(value) = value {
            keep.push_str(&format!("&{name}={}", params::encode(value)));
        }
    }
    let content = off_or_dropped().await.part(filters(
        tenant.as_deref(),
        kind,
        state.as_deref(),
        days_text.as_deref(),
    ));
    let content = content.part(list(frame, conn, &filter, "/errors", &keep).await?);
    Ok(frame.answer(StatusCode::OK, "errors", "Errors", content))
}

/// `/tenants/{id}/errors`.
pub(crate) async fn tenant(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let id = frame.arrival.param.clone().unwrap_or_default();
    let Some(tenant) = registry::find(conn, &id).await? else {
        return Ok(parts::no_tenant(frame));
    };
    if !store::ready(conn).await? {
        let content = parts::paragraph(NOT_MIGRATED);
        return Ok(frame.answer(StatusCode::OK, "tenants", "Errors", content));
    }
    expire(conn, frame.arrival.now).await?;
    let filter = Filter {
        tenant: Some(tenant.id.clone()),
        ..Filter::default()
    };
    let path = format!("/tenants/{}/errors", params::encode(&tenant.id));
    let content = off_or_dropped()
        .await
        .part(list(frame, conn, &filter, &path, "").await?);
    Ok(frame.answer(StatusCode::OK, "tenants", "Errors", content))
}

async fn off_or_dropped() -> Html {
    let mut html = Html::default();
    if !laravel::config().section::<ErrorLogSettings>().enabled {
        html = html.part(parts::paragraph(OFF));
    }
    let dropped = errorlog::dropped().await;
    if dropped > 0 {
        html = html.part(parts::paragraph(&format!(
            "This server process could not record {dropped} errors since it started."
        )));
    }
    html
}

async fn list(
    frame: &Frame<'_>,
    conn: &Connection,
    filter: &Filter,
    path: &str,
    keep: &str,
) -> laravel::Result<Html> {
    let number = params::page(&frame.arrival.query);
    let (entries, total) = store::page(conn, filter, number).await?;
    if entries.is_empty() {
        return Ok(parts::paragraph("No error matches."));
    }
    let mut rows = Html::default();
    for entry in &entries {
        rows = rows.part(parts::row([
            parts::moment(&format::time(entry.last_at)),
            owner(&entry.tenant),
            parts::text(label(entry)),
            link(entry),
            parts::text(&entry.place),
            parts::text(&entry.hits.to_string()),
            parts::text(if entry.solved_at.is_some() {
                "solved"
            } else {
                "open"
            }),
        ]));
    }
    let mut html = parts::table(
        "Errors",
        &[
            "Last seen",
            "Tenant",
            "Kind",
            "Error",
            "Where",
            "Count",
            "State",
        ],
        rows,
    );
    let pages = total.div_ceil(PAGE_SIZE).max(1);
    if pages > 1 {
        html = html.raw("<nav class=\"pager\" aria-label=\"Pages\">");
        if number > 1 {
            html = html.part(to(path, number.min(pages + 1) - 1, keep, "Previous"));
        }
        html = html
            .raw("<span>Page ")
            .text(&number.to_string())
            .raw(" of ")
            .text(&pages.to_string())
            .raw("</span>");
        if number < pages {
            html = html.part(to(path, number + 1, keep, "Next"));
        }
        html = html.raw("</nav>");
    }
    Ok(html)
}

fn to(path: &str, number: u64, keep: &str, label: &'static str) -> Html {
    Html::default()
        .raw("<a href=\"")
        .raw(PREFIX)
        .text(path)
        .text(&format!("?page={number}{keep}"))
        .raw("\">")
        .raw(label)
        .raw("</a>")
}

pub(super) fn owner(tenant: &str) -> Html {
    if tenant.is_empty() {
        parts::quiet("central")
    } else {
        parts::tenant_link(tenant)
    }
}

pub(super) fn label(entry: &Entry) -> &'static str {
    ErrorKind::parse(&entry.kind).map_or("Other", ErrorKind::label)
}

fn link(entry: &Entry) -> Html {
    Html::default()
        .raw("<a href=\"")
        .raw(PREFIX)
        .raw("/errors/")
        .text(&entry.id.to_string())
        .raw("\">")
        .text(&entry.error_type)
        .raw("</a><br>")
        .part(parts::quiet(&entry.message))
}

fn filters(
    tenant: Option<&str>,
    kind: Option<&str>,
    state: Option<&str>,
    days: Option<&str>,
) -> Html {
    let mut kinds = vec![("", "Any")];
    kinds.extend(ErrorKind::ALL.map(|kind| (kind.as_str(), kind.label())));
    Html::default()
        .raw("<form class=\"search\" method=\"get\" action=\"")
        .raw(PREFIX)
        .raw("/errors\"><div><label for=\"tenant\">Tenant id, or @central</label>")
        .raw("<input id=\"tenant\" name=\"tenant\" maxlength=\"100\" value=\"")
        .text(tenant.unwrap_or_default())
        .raw("\"></div>")
        .part(select("kind", "Kind", &kinds, kind))
        .part(select(
            "state",
            "State",
            &[("", "Any"), ("open", "Open"), ("solved", "Solved")],
            state,
        ))
        .part(select(
            "days",
            "Seen in",
            &[
                ("", "Any time"),
                ("1", "The last day"),
                ("7", "The last 7 days"),
                ("30", "The last 30 days"),
            ],
            days,
        ))
        .raw("<button type=\"submit\">Filter</button></form>")
}

fn select(
    name: &'static str,
    label: &'static str,
    options: &[(&'static str, &'static str)],
    chosen: Option<&str>,
) -> Html {
    let mut html = Html::default()
        .raw("<div><label for=\"")
        .raw(name)
        .raw("\">")
        .raw(label)
        .raw("</label><select id=\"")
        .raw(name)
        .raw("\" name=\"")
        .raw(name)
        .raw("\">");
    for (value, words) in options {
        html = html.raw("<option value=\"").raw(value).raw("\"");
        if chosen.unwrap_or_default() == *value {
            html = html.raw(" selected");
        }
        html = html.raw(">").raw(words).raw("</option>");
    }
    html.raw("</select></div>")
}
