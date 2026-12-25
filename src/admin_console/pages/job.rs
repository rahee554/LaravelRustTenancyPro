//! One job: its items and, while it runs, Cancel. With the script the page follows
//! `/jobs/{id}/state`; without it the page reloads itself. Neither keeps the session alive.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::{Look, form};
use super::parts::{self, Frame};
use crate::admin_console::danger;
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::jobs::{JobKind, Options};
use crate::admin_console::params;
use crate::admin_console::respond;
use crate::admin_console::role::AdminRole;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::sizes;
use crate::admin_console::store::jobs::{self as store, ItemRow, JobRow};
use crate::ops::backup::BackupScope;

pub(super) async fn read(
    frame: &Frame<'_>,
    conn: &Connection,
) -> laravel::Result<Option<(JobRow, Vec<ItemRow>)>> {
    store::expire(conn, frame.arrival.now).await?;
    let id = frame.arrival.param.clone().unwrap_or_default();
    let Some(job) = store::find(conn, &id).await? else {
        return Ok(None);
    };
    let items = store::items(conn, &id).await?;
    Ok(Some((job, items)))
}

/// Changes whenever the page would.
fn version(job: &JobRow, items: &[ItemRow]) -> String {
    let mut all = format!("{}/{}", job.status, job.cancel_at.is_some());
    for item in items {
        all.push_str(&format!("/{}:{}", item.status, item.message));
    }
    crate::admin_console::secrets::hash_token(&all).expose()[..16].to_owned()
}

/// What makes an open page follow the job: the script asks for its state, and without the script
/// the page reloads. `here` is the page's path; it is loaded with `?poll=1`.
pub(super) fn follow(job: &JobRow, items: &[ItemRow], here: &str) -> Html {
    Html::default()
        .raw("<div data-job-state=\"")
        .text(&format!("{PREFIX}/jobs/{}/state", job.id))
        .raw("\" data-job-page=\"")
        .text(&format!("{here}?poll=1"))
        .raw("\" data-version=\"")
        .text(&version(job, items))
        .raw("\"></div><noscript><meta http-equiv=\"refresh\" content=\"5;url=")
        .text(&format!("{here}?poll=1"))
        .raw("\"></noscript>")
}

pub(crate) async fn state(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let (status, body) = match read(frame, conn).await? {
        Some((job, items)) => (
            StatusCode::OK,
            serde_json::json!({
                "version": version(&job, &items),
                "open": store::is_open(&job.status),
            }),
        ),
        None => (StatusCode::NOT_FOUND, serde_json::json!({})),
    };
    Ok(respond::with_body(
        status,
        "application/json",
        body.to_string(),
        frame.arrival.https,
    ))
}

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let Some((job, items)) = read(frame, conn).await? else {
        let content = parts::paragraph("There is no such job.");
        return Ok(frame.answer(StatusCode::NOT_FOUND, "jobs", "Not found", content));
    };
    let open = store::is_open(&job.status);
    let done = items.iter().filter(|i| !store::is_open(&i.status)).count();
    let here = format!("{PREFIX}/jobs/{}", job.id);
    let mut content = Html::default();
    if params::get(&frame.arrival.query, "busy").is_some() {
        content = content.part(parts::paragraph(
            "Nothing was started: this job is already working on the tenant.",
        ));
    }
    let options = Options::decode(job.options.clone());
    let scope = options.get("scope").and_then(|s| BackupScope::parse(&s));
    let first = match scope {
        _ if options.flag("backup") => ", with a backup first",
        Some(BackupScope::Database) => ", for the database",
        Some(BackupScope::Files) => ", for the files",
        Some(BackupScope::Both) => ", for the database and the files",
        None => "",
    };
    let words = format!(
        "Started by {} at {}{first}.",
        job.actor,
        format::time(job.created_at)
    );
    content = content
        .part(parts::paragraph(&words))
        .part(Html::default().raw("<p role=\"status\">"))
        .part(parts::status(&job.status))
        .part(
            Html::default()
                .raw(" ")
                .text(&format!("Finished {done} of {}.", items.len())),
        )
        .part(Html::default().raw("</p>"));
    if let Some(at) = job.finished_at {
        let words = format!("Ended at {}.", format::time(at));
        content = content.part(parts::paragraph(&words));
    }
    if job.status == store::INTERRUPTED {
        content = content.part(parts::paragraph(
            "The server stopped while this job ran. Check the tenants before starting again.",
        ));
    }

    let mut rows = Html::default();
    for item in &items {
        rows = rows.part(parts::row([
            match item.target.as_str() {
                sizes::ALL => parts::text("All tenants"),
                danger::central::TARGET => parts::text("Central database"),
                // Dropped, and with it its page.
                id if job.kind == JobKind::Purge.as_str() && item.status == store::DONE => {
                    parts::text(id)
                }
                id => parts::tenant_link(id),
            },
            parts::status(&item.status),
            parts::text(&item.message),
        ]));
    }
    content = content.part(parts::table(
        "Tenants",
        &["Tenant", "State", "Result"],
        rows,
    ));

    if open {
        content = content
            .part(follow(&job, &items, &here))
            .part(if job.cancel_at.is_some() {
                parts::paragraph("Cancel asked: the job stops as soon as it can.")
            } else if frame.role >= AdminRole::Operator {
                let path = format!("/jobs/{}/cancel", job.id);
                form(frame, &path, Html::default(), "Cancel job", Look::Plain)
            } else {
                Html::default()
            });
    }
    let title = JobKind::parse(&job.kind).map_or("Job", JobKind::label);
    Ok(frame.answer(StatusCode::OK, "jobs", title, content))
}
