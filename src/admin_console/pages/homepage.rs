//! A tenant's "Homepage" tab: the switch, where it is served, and the form.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::hidden;
use super::homepage_default;
use super::homepage_form::{self, Shown};
use super::parts::{self, Frame};
use crate::admin_console::homepage::{BY_APPLICATION, central, managed_by_application};
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::registry;
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;
use crate::optional::optional;
use crate::site::{HomepageMounted, Record, app_claims};

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let id = frame.arrival.param.clone().unwrap_or_default();
    let saved = params::get(&frame.arrival.query, "saved").is_some();
    let Some(record) = central().read(&id).await? else {
        return Ok(missing(frame));
    };
    let shown = Shown::stored(&record);
    let said = saved.then(|| parts::paragraph("Saved."));
    view(frame, conn, &id, &record, &shown, StatusCode::OK, said).await
}

pub(crate) fn missing(frame: &Frame<'_>) -> Response {
    let content = parts::paragraph("There is no tenant with this id.");
    frame.answer(StatusCode::NOT_FOUND, "tenants", "Not found", content)
}

/// The whole tab, with `shown` in the form and `said` above it.
pub(crate) async fn view(
    frame: &Frame<'_>,
    conn: &Connection,
    id: &str,
    record: &Record,
    shown: &Shown,
    status: StatusCode,
    said: Option<Html>,
) -> laravel::Result<Response> {
    let title = "Homepage";
    let mut content = Html::default();
    if managed_by_application().await? {
        content = content.part(parts::paragraph(BY_APPLICATION));
        return Ok(frame.answer(status, "tenants", title, content));
    }
    if let Some(said) = said {
        content = content.part(said);
    }
    let state = if record.on {
        "The homepage is on."
    } else {
        "The homepage is off: its address answers as an unknown one does."
    };
    content = content.part(parts::paragraph(state));
    if record.status != "active" {
        content = content.part(parts::paragraph(
            "Visitors see no homepage while the tenant is not active.",
        ));
    }
    let operator = frame.role >= AdminRole::Operator;
    if operator {
        content = content.part(switch(frame, id, record.on));
    }
    content = content.part(address(conn, id).await?);
    content = content.part(parts::heading("Page"));
    content = content.part(if operator {
        homepage_form::form(frame, id, shown)
    } else {
        homepage_form::summary(&record.draft)
    });
    if frame.role == AdminRole::Owner {
        content = content.part(homepage_default::link());
    }
    Ok(frame.answer(status, "tenants", title, content))
}

fn switch(frame: &Frame<'_>, id: &str, on: bool) -> Html {
    let (state, label) = if on {
        ("off", "Turn homepage off")
    } else {
        ("on", "Turn homepage on")
    };
    Html::default()
        .raw("<form method=\"post\" action=\"")
        .raw(PREFIX)
        .raw("/tenants/")
        .text(&params::encode(id))
        .raw("/homepage/switch\">")
        .part(hidden("csrf", frame.session.csrf.expose()))
        .part(hidden("state", state))
        .raw("<button type=\"submit\">")
        .raw(label)
        .raw("</button></form>")
}

/// Which address serves the page, and how fast a change shows.
async fn address(conn: &Connection, id: &str) -> laravel::Result<Html> {
    let domains = registry::domains(conn, &[id.to_owned()]).await?;
    let domains = domains.get(id).cloned().unwrap_or_default();
    let mounted = optional::<HomepageMounted>().await?.is_some();
    let mut html = parts::heading("Address");
    if domains.is_empty() {
        html = html.part(parts::paragraph(
            "This tenant has no domain, so no address shows a homepage.",
        ));
    }
    for domain in &domains {
        let claimed = app_claims("/", domain);
        let words = match (mounted, claimed) {
            (true, false) => format!("https://{domain}/ shows this homepage."),
            (true, true) => format!(
                "https://{domain}/ is answered by your application's own page, not by this one."
            ),
            (false, _) => format!(
                "https://{domain}/ shows it only if your application serves it: add \
                 `with_homepage` to TenancyServiceProvider, or call `site_routes` with \
                 `SiteRoutes::central`."
            ),
        };
        html = html.part(parts::paragraph(&words));
    }
    Ok(html.part(parts::paragraph(
        "A change shows at the next request on every server: the page is not cached. A change of \
         the tenant's status may take as long as a server's tenant cache where your own routes \
         serve the page.",
    )))
}
