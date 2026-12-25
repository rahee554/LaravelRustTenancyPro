//! `/modules`: every module, what it needs and brings, who has it, what waits, and the rules for
//! tenants.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::{Look, form, hidden};
use super::module_types;
use super::parts::{self, Frame};
use crate::admin_console::html::Html;
use crate::admin_console::jobs;
use crate::admin_console::module_view::{self, Registered, Usage};
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::store::facts;
use crate::module_rules::Start;
use crate::modules::CORE;

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let content = match module_view::registered().await? {
        Some(modules) => content(frame, conn, &modules).await?,
        None => parts::paragraph(module_view::NONE),
    };
    Ok(frame.answer(StatusCode::OK, "modules", "Modules", content))
}

async fn content(
    frame: &Frame<'_>,
    conn: &Connection,
    modules: &Registered,
) -> laravel::Result<Html> {
    let usage = module_view::usage(conn, modules).await?;
    let ids: Vec<String> = usage.tenants.iter().map(|(id, _)| id.clone()).collect();
    let checked = facts::for_ids(conn, &ids).await?;
    let behind = |id: &str| {
        checked
            .get(id)
            .and_then(|f| f.pending)
            .is_some_and(|n| n > 0)
    };

    let mut rows = Html::default();
    for module in modules.catalog().keys() {
        rows = rows.part(parts::row(cells(modules, &usage, module, &behind)));
    }
    let mut content = parts::paragraph(
        "Migrations of a module run only for the tenants that have it. \"Behind\" counts tenants \
         with any migration waiting at their last check.",
    )
    .part(parts::table(
        "Modules",
        &[
            "Module",
            "Needs",
            "Migrations",
            "Default data",
            "Tenants",
            "Without data",
            "Behind",
            "For tenants",
        ],
        rows,
    ))
    .part(module_types::section(modules, &usage).await?);
    if frame.role >= AdminRole::Operator {
        let fields = hidden("request", &jobs::request_key()?);
        content = content
            .part(parts::heading("Default data"))
            .part(parts::paragraph(
                "One job adds what is missing to every active tenant, up to 1000.",
            ))
            .part(form(
                frame,
                "/modules/seed",
                fields,
                "Seed all tenants that need it",
                Look::Plain,
            ));
    }
    if frame.role >= AdminRole::Owner {
        if let Some(words) = left(modules, &usage) {
            content = content.part(parts::paragraph(&words));
        }
        content = content
            .part(rules(frame, modules)?)
            .part(module_types::way_back(frame, modules)?);
    }
    Ok(content)
}

/// How many tenants an "every tenant" rule has not reached.
fn left(modules: &Registered, usage: &Usage) -> Option<String> {
    let mut always = modules.rules.always(modules.catalog()).ok()?;
    always.retain(|module| module != CORE);
    if !usage.knows_modules() {
        return None;
    }
    let count = usage.lacking(&always).len();
    (count > 0).then(|| {
        format!(
            "Tenants that still lack an \"every tenant\" module: {count}. Save the rules \
             again to turn it on, for up to 1000 of them at a time."
        )
    })
}

fn cells(
    modules: &Registered,
    usage: &Usage,
    module: &str,
    behind: &dyn Fn(&str) -> bool,
) -> [Html; 8] {
    let link = Html::default()
        .raw("<a href=\"")
        .raw(PREFIX)
        .raw("/modules/")
        .text(module)
        .raw("\">")
        .text(modules.catalog().label(module))
        .raw("</a>");
    let needs = modules.needs(module);
    let needs = if needs.is_empty() {
        parts::quiet("nothing")
    } else {
        parts::text(&needs.join(", "))
    };
    let migrations = modules.migrations_of(module).map_or_else(
        || parts::quiet("not registered"),
        |names| parts::text(&names.len().to_string()),
    );
    let seedable = modules.seedable(module);
    let users = usage.users(module);
    let count = |n: Option<usize>| {
        n.map_or_else(
            || parts::quiet("not known"),
            |n| parts::text(&n.to_string()),
        )
    };
    let without = users.as_ref().and_then(|users| {
        if !seedable {
            return Some(0);
        }
        usage.seeded.as_ref()?;
        Some(
            users
                .iter()
                .filter(|(id, _)| usage.has_data(id, module) == Some(false))
                .count(),
        )
    });
    let late = users
        .as_ref()
        .map(|users| users.iter().filter(|(id, _)| behind(id)).count());
    [
        link,
        needs,
        migrations,
        parts::text(if seedable { "yes" } else { "no" }),
        count(users.as_ref().map(Vec::len)),
        count(without),
        count(late),
        parts::text(words(rule(modules, module))).part(module_types::changed(modules, module)),
    ]
}

/// The rule as it acts: what an "every tenant" module needs is for every tenant too.
pub(super) fn rule(modules: &Registered, module: &str) -> Start {
    if modules.for_everyone(module) {
        Start::Always
    } else {
        modules.rules.start(module)
    }
}

pub(super) const fn words(rule: Start) -> &'static str {
    match rule {
        Start::Always => "every tenant",
        Start::Default => "ticked for new tenants",
        Start::OnRequest => "only on request",
    }
}

fn rules(frame: &Frame<'_>, modules: &Registered) -> laravel::Result<Html> {
    let mut fields = hidden("request", &jobs::request_key()?)
        .part(hidden("revision", &modules.revision.to_string()));
    for module in modules.catalog().keys().filter(|key| *key != CORE) {
        fields = fields
            .raw("<label>")
            .text(modules.catalog().label(module))
            .raw(" <select name=\"rules[")
            .text(module)
            .raw("]\">");
        let current = modules.rules.start(module);
        for choice in [Start::OnRequest, Start::Default, Start::Always] {
            fields = fields
                .raw("<option value=\"")
                .raw(choice.as_str())
                .raw("\"");
            if choice == current {
                fields = fields.raw(" selected");
            }
            fields = fields.raw(">").raw(words(choice)).raw("</option>");
        }
        fields = fields.raw("</select></label>");
    }
    Ok(parts::heading("Rules for tenants")
        .part(parts::paragraph(
            "\"Ticked\" is the starting choice for a new tenant. \"Every tenant\" also turns the \
             module on for the tenants you have (as a job) and it cannot be turned off; run its \
             migrations afterwards.",
        ))
        .part(form(
            frame,
            "/modules/rules",
            fields,
            "Save rules",
            Look::Plain,
        )))
}
