//! The list of jobs, newest first.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::parts::{self, Frame};
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::jobs::JobKind;
use crate::admin_console::params;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::store::jobs::{self as store, PAGE_SIZE};

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    store::expire(conn, frame.arrival.now).await?;
    let number = params::page(&frame.arrival.query);
    let (jobs, total) = store::recent(conn, number).await?;
    let mut rows = Html::default();
    for job in &jobs {
        let link = Html::default()
            .raw("<a href=\"")
            .raw(PREFIX)
            .raw("/jobs/")
            .text(&job.id)
            .raw("\">")
            .raw(JobKind::parse(&job.kind).map_or("Job", JobKind::label))
            .raw("</a>");
        rows = rows.part(parts::row([
            link,
            parts::status(&job.status),
            parts::text(&job.actor),
            parts::moment(&format::time(job.created_at)),
        ]));
    }
    let content = if jobs.is_empty() {
        parts::paragraph("No jobs yet. Start one from a tenant's page.")
    } else {
        parts::table("Jobs", &["Job", "State", "Started by", "Started"], rows)
    };
    let content = content.part(parts::pager("jobs", None, number, total, PAGE_SIZE));
    Ok(frame.answer(StatusCode::OK, "jobs", "Jobs", content))
}
