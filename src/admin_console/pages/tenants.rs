//! The list of tenants, from the registry and the stored facts. No tenant database is opened.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::{Look, form, hidden};
use super::errors::{NOT_MIGRATED, OFF};
use super::parts::{self, Frame};
use super::site_link::SiteLinks;
use super::size_column::{self, Order};
use super::tenant_line::{self, HEADERS, Known};
use crate::admin_console::html::Html;
use crate::admin_console::jobs;
use crate::admin_console::params;
use crate::admin_console::registry::{self, Attention};
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::store::facts;
use crate::errorlog::settings::ErrorLogSettings;

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let search = params::get(&frame.arrival.query, "q");
    let number = params::page(&frame.arrival.query);
    let order = Order::of(&frame.arrival.query);
    let (tenants, total) = size_column::page(conn, search.as_deref(), number, order).await?;
    let sizes = size_column::load(conn).await?;
    let ids: Vec<String> = tenants.iter().map(|tenant| tenant.id.clone()).collect();
    let domains = registry::domains(conn, &ids).await?;
    let known = facts::for_ids(conn, &ids).await?;
    let attention = registry::attention(conn, &ids).await?;
    let links = SiteLinks::load().await?;

    let mut rows = Html::default();
    for tenant in &tenants {
        let known = Known {
            links: &links,
            attention: &attention,
            domains: domains.get(&tenant.id).map_or(&[], Vec::as_slice),
            facts: known.get(&tenant.id),
            size: sizes.cell(&tenant.id),
        };
        rows = rows.part(tenant_line::line(frame, tenant, known).await?);
    }

    let mut content = tenant_line::done(&frame.arrival.query)
        .part(everyone(attention.all.as_ref()))
        .part(error_log(&attention))
        .raw("<div class=\"toolbar\">")
        .part(search_form(search.as_deref()))
        .raw("<div class=\"row\">");
    if frame.role >= AdminRole::Operator && total > 0 {
        let fields = hidden("request", &jobs::request_key()?);
        content = content.part(form(frame, "/inspect", fields, "Check all", Look::Plain));
    }
    if frame.role == AdminRole::Owner {
        content = content
            .raw("<a class=\"button primary\" href=\"")
            .raw(PREFIX)
            .raw("/tenants/new\">New tenant</a>");
    }
    content = content.raw("</div></div>");
    content = content.part(size_column::choices(order, search.as_deref()));
    content = if tenants.is_empty() {
        content.part(parts::paragraph(if search.is_some() {
            "No tenant matches."
        } else if total == 0 {
            "No tenants yet. An owner creates one here, or with `tenant:create` on the server."
        } else {
            "There are no tenants on this page."
        }))
    } else {
        let count = if total == 1 {
            "1 tenant".to_owned()
        } else {
            format!("{total} tenants")
        };
        content
            .raw("<p>")
            .part(parts::quiet(&count))
            .raw("</p>")
            .part(parts::table("Tenants", &HEADERS, rows))
    };
    content = content.part(size_column::pager(order, search.as_deref(), number, total));
    Ok(frame.answer(StatusCode::OK, "tenants", "Tenants", content))
}

/// Why rows may lack the mark of an open error.
fn error_log(attention: &Attention) -> Html {
    let unread = match (&attention.errors, attention.no_error_table) {
        (Some(_), _) => None,
        (None, true) => Some(NOT_MIGRATED),
        (None, false) => Some("Open errors could not be read, so rows are not marked for them."),
    };
    let on = laravel::config().section::<ErrorLogSettings>().enabled;
    let mut html = Html::default();
    for words in [unread, (!on).then_some(OFF)].into_iter().flatten() {
        html = html
            .raw("<div class=\"notice\">")
            .part(parts::paragraph(words))
            .raw("</div>");
    }
    html
}

/// Maintenance of all tenants: it is not repeated in every row.
fn everyone(maintenance: Option<&Option<String>>) -> Html {
    let Some(message) = maintenance else {
        return Html::default();
    };
    let html = Html::default().raw(
        "<p class=\"notice\"><strong>All tenants are in maintenance.</strong> Visitors of every \
         tenant read the maintenance page.",
    );
    match message {
        Some(message) => html.raw(" Its message: ").text(message),
        None => html,
    }
    .raw("</p>")
}

fn search_form(search: Option<&str>) -> Html {
    Html::default()
        .raw("<form class=\"search\" method=\"get\" role=\"search\" action=\"")
        .raw(PREFIX)
        .raw("/tenants\"><div><label for=\"q\">Id, name or domain</label>")
        .raw("<input id=\"q\" name=\"q\" type=\"search\" maxlength=\"100\" value=\"")
        .text(search.unwrap_or_default())
        .raw("\"></div><button type=\"submit\">Search</button></form>")
}
