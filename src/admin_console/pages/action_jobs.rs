//! Back up now, migrate now and check now. Each is a job, whose page shows the progress.

use super::actions::{Look, Subject, group, hidden, line_form};
use crate::admin_console::html::Html;
use crate::admin_console::jobs;
use crate::ops::backup::BackupScope;

/// What to back up. One click without touching it backs up the database.
pub(super) fn scope_field() -> Html {
    let mut html = Html::default().raw(
        "<div class=\"field narrow\"><label for=\"scope\">What to back up</label>\
         <select id=\"scope\" name=\"scope\">",
    );
    for scope in BackupScope::ALL {
        html = html.raw("<option value=\"").raw(scope.name()).raw("\"");
        if scope == BackupScope::default() {
            html = html.raw(" selected");
        }
        html = html.raw(">").raw(scope.label()).raw("</option>");
    }
    html.raw("</select></div>")
}

pub(super) fn part(subject: &Subject<'_>) -> laravel::Result<Html> {
    let id = &subject.tenant.id;
    let key = || Ok::<_, laravel::Error>(hidden("request", &jobs::request_key()?));
    let backup = line_form(
        subject.frame,
        &format!("/tenants/{id}/backup"),
        key()?.part(scope_field()),
        "Back up now",
        Look::Plain,
    );
    // The choice is part of this form and stands right before its button.
    let first = key()?.part(Html::default().raw(
        "<label class=\"tick\"><input type=\"checkbox\" name=\"backup\" value=\"1\" checked> \
         Back up first</label>",
    ));
    let migrate = line_form(
        subject.frame,
        &format!("/tenants/{id}/migrate"),
        first,
        "Migrate now",
        Look::Plain,
    );
    let check = line_form(
        subject.frame,
        "/inspect",
        key()?.part(hidden("tenant", id)),
        "Check now",
        Look::Plain,
    );
    let saves = "Saves a copy on this server. Files are those on this server's disk; files on S3 are in no \
                 backup.";
    let runs = "Runs the pending migrations of this tenant.";
    let reads = "Reads the engine, the size and what is pending.";
    Ok(group("Back up", saves, backup)
        .part(group("Migrate", runs, migrate))
        .part(group("Check", reads, check)))
}
