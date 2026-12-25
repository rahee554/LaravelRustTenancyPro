//! `/modules/{module}`: one module and the tenants that have it.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::modules::{rule, words};
use super::parts::{self, Frame};
use crate::admin_console::html::Html;
use crate::admin_console::module_view::{self, Registered};
use crate::admin_console::params;
use crate::admin_console::registry::PER_PAGE;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::store::facts;

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let Some(modules) = module_view::registered().await? else {
        let content = parts::paragraph(module_view::NONE);
        return Ok(frame.answer(StatusCode::OK, "modules", "Modules", content));
    };
    let key = frame.arrival.param.clone().unwrap_or_default();
    if !modules.catalog().contains(&key) {
        let content = parts::paragraph("There is no module with this name.");
        return Ok(frame.answer(StatusCode::NOT_FOUND, "modules", "Not found", content));
    }
    let content = content(frame, conn, &modules, &key).await?;
    let title = format!("Module {key}");
    Ok(frame.answer(StatusCode::OK, "modules", &title, content))
}

async fn content(
    frame: &Frame<'_>,
    conn: &Connection,
    modules: &Registered,
    key: &str,
) -> laravel::Result<Html> {
    let needs = modules.needs(key).join(", ");
    let mut content = parts::paragraph(&format!(
        "Needs: {}. For tenants: {}. Default data: {}.",
        if needs.is_empty() { "nothing" } else { &needs },
        words(rule(modules, key)),
        if modules.seedable(key) { "yes" } else { "no" },
    ))
    .part(parts::heading("Migrations"));
    content = match modules.migrations_of(key) {
        Some(names) if !names.is_empty() => {
            let mut list = Html::default().raw("<ul>");
            for line in &names {
                list = list.raw("<li>").text(&line.name);
                if !line.with.is_empty() {
                    list = list.part(parts::quiet(&format!(
                        " (only together with {})",
                        line.with.join(", ")
                    )));
                }
                list = list.raw("</li>");
            }
            content.part(list.raw("</ul>"))
        }
        Some(_) => content.part(parts::paragraph("This module has none.")),
        None => content.part(parts::paragraph("They are not registered.")),
    };

    content = content.part(parts::heading("Tenants"));
    let usage = module_view::usage(conn, modules).await?;
    let Some(users) = usage.users(key) else {
        return Ok(content.part(parts::paragraph("The module store cannot list them.")));
    };
    if users.is_empty() {
        return Ok(content.part(parts::paragraph("No tenant has this module.")));
    }
    let number = params::page(&frame.arrival.query);
    let skip = usize::try_from((number - 1).saturating_mul(PER_PAGE)).unwrap_or(usize::MAX);
    let shown: Vec<_> = users.iter().skip(skip).take(PER_PAGE as usize).collect();
    let ids: Vec<String> = shown.iter().map(|user| user.0.clone()).collect();
    let checked = facts::for_ids(conn, &ids).await?;
    let mut rows = Html::default();
    for user in shown {
        let (id, status) = (&user.0, &user.1);
        let link = Html::default()
            .raw("<a href=\"")
            .raw(PREFIX)
            .raw("/tenants/")
            .text(&params::encode(id))
            .raw("/modules\">")
            .text(id)
            .raw("</a>");
        let data = if !modules.seedable(key) {
            parts::quiet("none")
        } else {
            let found = usage
                .seeded
                .as_ref()
                .map(|all| all.get(&(id.clone(), key.to_owned())));
            match found {
                Some(Some(at)) => parts::moment(at.as_deref().unwrap_or("added")),
                Some(None) => parts::text("waiting"),
                None => parts::quiet("not known"),
            }
        };
        let pending = match checked.get(id).and_then(|f| f.pending) {
            Some(0) => parts::text("none"),
            Some(count) => parts::text(&count.to_string()),
            None => parts::quiet("not known"),
        };
        rows = rows.part(parts::row([link, parts::status(status), data, pending]));
    }
    Ok(content
        .part(parts::table(
            "Tenants with this module",
            &["Tenant", "Status", "Default data", "Migrations waiting"],
            rows,
        ))
        .part(pager(key, number, users.len() as u64)))
}

fn pager(key: &str, page: u64, total: u64) -> Html {
    let pages = total.div_ceil(PER_PAGE).max(1);
    let mut html = Html::default();
    for (to, label, there) in [
        (page.saturating_sub(1), "Previous", page > 1),
        (page.saturating_add(1), "Next", page < pages),
    ] {
        if there {
            html = html
                .raw("<a href=\"")
                .raw(PREFIX)
                .raw("/modules/")
                .text(key)
                .text(&format!("?page={to}"))
                .raw("\">")
                .raw(label)
                .raw("</a> ");
        }
    }
    html
}
