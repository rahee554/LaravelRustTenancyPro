//! What restoring one backup will do, and the form that starts it.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::actions::hidden;
use super::confirm::{self, Danger};
use super::parts::{self, Frame};
use crate::admin_console::danger;
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::registry;
use crate::admin_console::respond;
use crate::admin_console::routes::PREFIX;
use crate::admin_console::tenant_port::{self, tenant_port};
use crate::ops::backup::BackupScope;

pub(super) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let id = frame.arrival.param.as_deref().unwrap_or_default();
    let backups = format!("/tenants/{}/backups", params::encode(id));
    let Some(file) = params::get(&frame.arrival.query, "file") else {
        // Which backup is chosen in the list.
        let to = format!("{PREFIX}{backups}");
        return Ok(respond::redirect(&to, frame.arrival.https));
    };
    let Some(tenant) = registry::find(conn, id).await? else {
        return Ok(parts::no_tenant(frame));
    };
    let Some(plan) = danger::restore::plan(tenant, &file).await? else {
        let content = parts::paragraph("This backup is not in the tenant's list.")
            .part(confirm::link(&backups, "Back to the backups"));
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        return Ok(frame.answer(status, "tenants", "Restore", content));
    };
    let (tenant, file) = (&plan.tenant, &plan.file);
    let taken = format::time(file.taken_at);
    let when = parts::moment(&taken)
        .raw(" ")
        .part(parts::quiet(&format::age(frame.arrival.now, file.taken_at)));
    let facts = parts::facts([
        ("Tenant", parts::text(&tenant.id)),
        (
            "Name",
            parts::text(tenant.name.as_deref().unwrap_or("None")),
        ),
        ("Status", parts::status(&tenant.status)),
        (
            "Database",
            parts::text(tenant.database.as_deref().unwrap_or("Not set")),
        ),
        ("Backup", parts::text(&file.name)),
        ("Holds", parts::text(file.scope.label())),
        ("Taken", when),
        (
            "Size",
            parts::text(&format::size(i64::try_from(file.bytes).ok())),
        ),
        (
            "Manifest",
            parts::text(if file.manifest { "Yes" } else { "Missing" }),
        ),
    ]);
    let (replaced, stays) = match file.scope {
        BackupScope::Database => (
            "The tenant's database is replaced by the one in this backup.",
            Some("The tenant's files are not in this backup and stay as they are."),
        ),
        BackupScope::Files => (
            "All files of the tenant are replaced by the files in this backup.",
            Some("The tenant's database is not in this backup and stays as it is."),
        ),
        BackupScope::Both => (
            "The tenant's database and all its files are replaced by those in this backup.",
            None,
        ),
    };
    let lost = format!("{replaced} Everything written there after {taken} is lost.");
    let mut says = vec![lost.as_str()];
    says.extend(stays);
    says.extend([
        "The backup is checked completely first, and what is there now is backed up. If that fails, nothing is restored.",
        "The tenant stays as it is now. Activate it when you have looked at the data.",
    ]);
    if file.in_place {
        says.push(
            "If the restore stops half way, the database holds part of the data: restore again, or \
             restore the backup that was written first.",
        );
        says.extend(confirm::left_out());
    }
    let content = confirm::changed(frame)
        .part(parts::heading("Restore this backup"))
        .part(facts)
        .part(confirm::list(says));
    let content = content.part(if let Some(why) = plan.blocked {
        parts::paragraph(why)
    } else if tenant_port().await?.is_none() {
        parts::paragraph(tenant_port::NONE)
    } else {
        let action = Danger {
            path: &format!("/tenants/{}/restore", params::encode(&tenant.id)),
            word: &tenant.id,
            seen: &plan.seen,
            fields: hidden("file", &file.name),
            button: "Restore this backup",
        };
        confirm::danger(frame, action)?
    });
    let content = content.part(confirm::link(&backups, "Back to the backups"));
    Ok(frame.answer(StatusCode::OK, "tenants", "Restore", content))
}

/// The link on a line of the tenant's backups.
pub(super) fn link(tenant: &str, file: &str) -> Html {
    Html::default()
        .raw("<a href=\"")
        .raw(PREFIX)
        .text(&format!(
            "/tenants/{}/restore?file={}",
            params::encode(tenant),
            params::encode(file)
        ))
        .raw("\">Restore</a>")
}
