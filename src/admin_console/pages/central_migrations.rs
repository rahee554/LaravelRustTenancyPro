//! The pending central migrations, and the form that runs exactly those.

use laravel::http::{Response, StatusCode};

use super::confirm::{self, Danger};
use super::parts::{self, Frame};
use crate::admin_console::danger;
use crate::admin_console::html::Html;

pub(super) async fn page(frame: &Frame<'_>) -> laravel::Result<Response> {
    let content = confirm::changed(frame);
    let content = content.part(match danger::central::plan().await {
        None => parts::paragraph("Migrations could not be read."),
        Some(plan) if plan.pending.is_empty() => parts::paragraph("Nothing is pending."),
        Some(plan) => {
            let action = Danger {
                path: "/migrations/central",
                word: "central",
                seen: &plan.seen,
                fields: Html::default(),
                button: "Run these migrations",
            };
            let words = format!(
                "Migrations that will run, in this order: {}.",
                plan.pending.len()
            );
            parts::paragraph(&words)
                .part(confirm::list(plan.pending.iter().map(String::as_str)))
                .part(parts::paragraph(
                    "They change the central database, which every tenant needs. No backup of it \
                     is written here: write one on the server first.",
                ))
                .part(confirm::danger(frame, action)?)
        }
    });
    let content = content.part(confirm::link("/migrations", "All migrations"));
    let title = "Migrate the central database";
    Ok(frame.answer(StatusCode::OK, "migrations", title, content))
}
