//! One tenant's database, read live within a time limit: its tables and its migrations. Columns,
//! indexes and foreign keys open without a script.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::migrations;
use super::parts::{self, Frame};
use crate::admin_console::checker;
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::inspector;
use crate::admin_console::registry;
use crate::inspect::{Structure, Table};
use crate::plan::Target;

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let id = frame.arrival.param.as_deref().unwrap_or_default();
    let Some(tenant) = registry::find(conn, id).await? else {
        return Ok(parts::no_tenant(frame));
    };
    let looked = inspector::look(&tenant.id).await;
    let answered = looked.is_ok();
    let content = match looked {
        Ok(found) => {
            let name = tenant.database.as_deref().unwrap_or("Not set");
            let run = checker::migrations(&Target::Tenant(tenant.id.clone())).await;
            parts::facts([
                ("Engine", parts::text(found.engine)),
                ("Database", parts::text(name)),
                ("Size", parts::text(&format::size(found.size_bytes))),
                ("Tables", parts::text(&found.table_count.to_string())),
            ])
            .part(parts::heading("Tables"))
            .part(tables(&found))
            .part(parts::heading("Migrations"))
            .part(migrations::lists(run.as_ref()))
        }
        // A database that did not answer is not asked a second time, for its migrations.
        Err(problem) => Html::default()
            .raw("<p class=\"message\" role=\"alert\">")
            .text(problem.words())
            .raw(".</p>"),
    };
    let sizes = super::tenant_sizes::section(frame, conn, &tenant.id, answered).await?;
    let content = sizes.part(content);
    Ok(frame.answer(StatusCode::OK, "tenants", "Database", content))
}

fn tables(structure: &Structure) -> Html {
    if structure.tables.is_empty() {
        return parts::paragraph("This database has no tables.");
    }
    let mut rows = Html::default();
    for table in &structure.tables {
        let count = table
            .rows
            .map_or_else(|| "Not known".to_owned(), |n| n.to_string());
        rows = rows.part(parts::row([
            details(table),
            parts::text(&count),
            parts::text(&table.columns.len().to_string()),
            parts::text(&table.indexes.len().to_string()),
        ]));
    }
    let mut html = parts::table(
        "Tables",
        &["Table", "Estimated rows", "Columns", "Indexes"],
        rows,
    );
    if structure.table_count > structure.tables.len() {
        html = html.part(parts::paragraph(&format!(
            "The first {} of {} tables are listed.",
            structure.tables.len(),
            structure.table_count
        )));
    }
    html
}

fn details(table: &Table) -> Html {
    let mut html = Html::default()
        .raw("<details><summary>")
        .text(&table.name)
        .raw("</summary><ul>");
    for column in &table.columns {
        let mut about = column.type_name.clone();
        about.push_str(if column.nullable {
            ", may be empty"
        } else {
            ", required"
        });
        if column.auto_increment {
            about.push_str(", numbered automatically");
        }
        html = html
            .raw("<li>")
            .text(&column.name)
            .raw(" ")
            .part(parts::quiet(&about))
            .raw("</li>");
    }
    html = html.raw("</ul>");
    if !table.indexes.is_empty() {
        html = html.raw("<p>Indexes</p><ul>");
        for index in &table.indexes {
            let kind = if index.primary {
                "primary key"
            } else if index.unique {
                "unique"
            } else {
                "index"
            };
            let about = format!("{kind} on {}", index.columns.join(", "));
            html = html
                .raw("<li>")
                .text(&index.name)
                .raw(" ")
                .part(parts::quiet(&about))
                .raw("</li>");
        }
        html = html.raw("</ul>");
    }
    if !table.foreign_keys.is_empty() {
        html = html.raw("<p>Foreign keys</p><ul>");
        for key in &table.foreign_keys {
            let line = format!(
                "{} points to {} ({})",
                key.columns.join(", "),
                key.table,
                key.foreign_columns.join(", ")
            );
            html = html.raw("<li>").text(&line).raw("</li>");
        }
        html = html.raw("</ul>");
    }
    html.raw("</details>")
}
