//! Databases: the total, by engine, and the tenants by size, growth or age of the figure. Only
//! stored measurements are read.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::{Look, form, hidden};
use super::confirm;
use super::databases_order::{Sort, Totals, order, totals};
use super::parts::{self, Frame};
use super::size_words;
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::jobs;
use crate::admin_console::params;
use crate::admin_console::registry::{self, PER_PAGE};
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::sizes::{change, settings};
use crate::admin_console::store::sizes::{self as store, Latest};

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let sort = Sort::of(&frame.arrival.query);
    let mut known = store::all(conn).await?;
    // Only tenants of the registry: a dropped one is neither listed nor added up.
    let mut tenants: Vec<(String, Option<Latest>)> = registry::matching(conn, None)
        .await?
        .into_iter()
        .map(|tenant| {
            let row = known.remove(&tenant.id);
            (tenant.id, row)
        })
        .collect();
    let sum = totals(&tenants);
    order(&mut tenants, sort);

    let mut content = Html::default();
    if frame.role >= AdminRole::Operator && !tenants.is_empty() {
        let fields = hidden("request", &jobs::request_key()?);
        content = content.part(form(
            frame,
            "/databases/measure",
            fields,
            "Measure sizes",
            Look::Plain,
        ));
    }
    content = content.part(summary(&sum));
    if tenants.is_empty() {
        content = content.part(parts::paragraph("No tenants yet."));
    } else {
        content = content.part(list(&tenants, sort, frame));
    }
    if frame.role >= AdminRole::Owner {
        content = content.part(confirm::link("/databases/logins", "Root logins"));
    }
    Ok(frame.answer(StatusCode::OK, "databases", "Databases", content))
}

fn summary(sum: &Totals) -> Html {
    let estimate = sum.engines.contains_key("MySQL") || sum.engines.contains_key("MariaDB");
    let mut words = format!(
        "Total of the last measurements: {} in {} databases{}.",
        format::size(Some(sum.bytes)),
        sum.measured,
        if estimate { " (partly estimates)" } else { "" }
    );
    if sum.unmeasured > 0 {
        words.push_str(&format!(" {} not measured yet.", sum.unmeasured));
    }
    if sum.failed > 0 {
        words.push_str(&format!(
            " {} could not be reached at the last try; their older figure is used.",
            sum.failed
        ));
    }
    let mut html = parts::paragraph(&words);
    if sum.shared > 0 {
        html = html.part(parts::paragraph(&format!(
            "{} tenants use the shared database. Its size cannot be split by tenant and is not \
             in the total.",
            sum.shared
        )));
    }
    if !sum.engines.is_empty() {
        let mut rows = Html::default();
        for (engine, (count, bytes)) in &sum.engines {
            rows = rows.part(parts::row([
                parts::text(engine),
                parts::text(&count.to_string()),
                parts::text(&format::size(Some(*bytes))),
                size_words::bar(*bytes, sum.bytes),
            ]));
        }
        html = html.part(parts::table(
            "By engine",
            &["Engine", "Databases", "Size", "Share"],
            rows,
        ));
    }
    html
}

fn link(sort: &'static str, number: u64) -> Html {
    Html::default()
        .raw("<a href=\"")
        .raw(PREFIX)
        .raw("/databases?sort=")
        .raw(sort)
        .raw("&amp;page=")
        .text(&number.to_string())
        .raw("\">")
}

fn list(tenants: &[(String, Option<Latest>)], sort: Sort, frame: &Frame<'_>) -> Html {
    let warn = settings::current().warn_mb;
    let mut choices = Html::default().raw("<p>Order by: ");
    let mut chosen = "size";
    for (choice, name, label) in Sort::ALL {
        choices = if choice == sort {
            chosen = name;
            choices.raw("<strong>").raw(label).raw("</strong> ")
        } else {
            choices.part(link(name, 1)).raw(label).raw("</a> ")
        };
    }

    let pages = (tenants.len() as u64).div_ceil(PER_PAGE).max(1);
    let number = params::page(&frame.arrival.query).min(pages);
    let before = usize::try_from((number - 1).saturating_mul(PER_PAGE)).unwrap_or(usize::MAX);
    let take = usize::try_from(PER_PAGE).unwrap_or(usize::MAX);
    let mut rows = Html::default();
    for (id, row) in tenants.iter().skip(before).take(take) {
        rows = rows.part(line(id, row.as_ref(), warn, frame.arrival.now));
    }
    let mut html = choices.raw("</p>").part(parts::table(
        "Databases by tenant",
        &["Tenant", "Engine", "Size", "7 days", "Measured"],
        rows,
    ));
    if pages > 1 {
        html = html.raw("<nav class=\"pager\" aria-label=\"Pages\">");
        if number > 1 {
            html = html.part(link(chosen, number - 1)).raw("Previous</a>");
        }
        html = html
            .raw("<span>Page ")
            .text(&number.to_string())
            .raw(" of ")
            .text(&pages.to_string())
            .raw("</span>");
        if number < pages {
            html = html.part(link(chosen, number + 1)).raw("Next</a>");
        }
        html = html.raw("</nav>");
    }
    html
}

fn line(id: &str, row: Option<&Latest>, warn_mb: u64, now: i64) -> Html {
    let tenant = Html::default()
        .raw("<a href=\"")
        .raw(PREFIX)
        .raw("/tenants/")
        .text(&params::encode(id))
        .raw("/database\">")
        .text(id)
        .raw("</a>");
    let Some(row) = row else {
        return parts::row([
            tenant,
            parts::quiet("not known"),
            parts::quiet("not measured"),
            parts::quiet("not known"),
            parts::quiet("never"),
        ]);
    };
    if row.is_shared() {
        return parts::row([
            tenant,
            parts::text("shared database"),
            parts::quiet("cannot be split"),
            parts::quiet("cannot be split"),
            parts::text(&format::age(now, row.tried_at)),
        ]);
    }
    let engine = row.engine.as_deref();
    let mut size = parts::text(&size_words::size(row.total, engine));
    if change::over(row.total, warn_mb) {
        size = size.raw("<br><strong>over the warning limit</strong>");
    }
    let week = match change::growth(row.total, row.week) {
        None => parts::quiet("no earlier measurement"),
        Some(change) => {
            parts::text(&change::signed(change).unwrap_or_else(|| "no change".to_owned()))
        }
    };
    let mut measured = match row.taken_at {
        Some(at) => parts::text(&format::age(now, at)),
        None => parts::quiet("never"),
    };
    if let Some(problem) = &row.problem {
        measured = measured
            .raw("<br><span class=\"problem\">")
            .text(&format!(
                "last try {}: {problem}",
                format::age(now, row.tried_at)
            ))
            .raw("</span>");
    }
    parts::row([
        tenant,
        parts::text(size_words::engine(engine)),
        size,
        week,
        measured,
    ])
}
