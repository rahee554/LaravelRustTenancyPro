//! Backup files by tenant. Read only: nothing can be downloaded here.

use laravel::db::Connection;
use laravel::http::{Response, StatusCode};

use super::parts::{self, Frame};
use super::{confirm, restore};
use crate::admin_console::format;
use crate::admin_console::html::Html;
use crate::admin_console::params;
use crate::admin_console::registry::{self, PER_PAGE};
use crate::admin_console::role::AdminRole;
use crate::backups::list::{self, BackupFile};
use crate::tenant::TenantId;

/// Files listed per tenant on the page of all tenants.
const LATEST: usize = 3;
/// Files listed on one tenant's page.
const MOST: usize = 50;

pub(crate) async fn page(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let number = params::page(&frame.arrival.query);
    let (tenants, total) = registry::page(conn, None, number).await?;
    let mut rows = Html::default();
    let mut any = false;
    for tenant in &tenants {
        let files = files(&tenant.id).await;
        let now = frame.arrival.now;
        match files.as_deref() {
            None => rows = rows.part(empty_line(&tenant.id, "Could not be read")),
            Some([]) => rows = rows.part(empty_line(&tenant.id, "No backup")),
            Some(files) => {
                for file in files.iter().take(LATEST) {
                    any = true;
                    let mut cells = vec![parts::tenant_link(&tenant.id)];
                    cells.extend(cells_of(file, now));
                    rows = rows.part(parts::row(cells));
                }
            }
        }
    }
    let mut content = parts::paragraph("Backup files are on this server only.");
    content = if tenants.is_empty() {
        content.part(parts::paragraph("There are no tenants to show."))
    } else {
        content.part(parts::table(
            "Backups by tenant",
            &["Tenant", "File", "Taken", "Size", "Manifest"],
            rows,
        ))
    };
    if any {
        content = content.part(parts::paragraph(
            "The newest three of each tenant. A tenant's page lists more.",
        ));
    }
    content = content.part(parts::pager("backups", None, number, total, PER_PAGE));
    Ok(frame.answer(StatusCode::OK, "backups", "Backups", content))
}

/// The page of one tenant's backups.
pub(crate) async fn tenant(frame: &Frame<'_>, conn: &Connection) -> laravel::Result<Response> {
    let id = frame.arrival.param.as_deref().unwrap_or_default();
    let Some(tenant) = registry::find(conn, id).await? else {
        return Ok(parts::no_tenant(frame));
    };
    let content =
        parts::paragraph("Backup files are on this server only.").part(of(frame, &tenant.id).await);
    Ok(frame.answer(StatusCode::OK, "tenants", "Backups", content))
}

async fn of(frame: &Frame<'_>, id: &str) -> Html {
    let Some(files) = files(id).await else {
        return parts::paragraph("Backups could not be read.");
    };
    if files.is_empty() {
        return parts::paragraph("There is no backup of this tenant.");
    }
    let owner = frame.role == AdminRole::Owner;
    let restores = owner && confirm::is_on();
    let mut rows = Html::default();
    for file in files.iter().take(MOST) {
        let mut cells = cells_of(file, frame.arrival.now)
            .into_iter()
            .collect::<Vec<_>>();
        if restores {
            cells.push(restore::link(id, &file.name));
        }
        rows = rows.part(parts::row(cells));
    }
    let headers: &[&str] = &["File", "Taken", "Size", "Manifest", "Restore"];
    let columns = if restores { headers } else { &headers[..4] };
    let table = parts::table("Backups", columns, rows);
    if owner && !restores {
        return table
            .part(parts::heading("Restore"))
            .part(parts::paragraph(confirm::OFF));
    }
    table
}

/// `None` when the folder cannot be told.
async fn files(id: &str) -> Option<Vec<BackupFile>> {
    let id = TenantId::new(id).ok()?;
    list::list(&id).await.ok()
}

fn cells_of(file: &BackupFile, now: i64) -> [Html; 4] {
    let taken = parts::moment(&format::time(file.taken_at))
        .raw(" ")
        .part(parts::quiet(&format::age(now, file.taken_at)));
    [
        parts::text(&file.name),
        taken,
        parts::text(&format::size(i64::try_from(file.bytes).ok())),
        parts::text(if file.manifest { "Yes" } else { "Missing" }),
    ]
}

fn empty_line(id: &str, why: &str) -> Html {
    parts::row([
        parts::tenant_link(id),
        parts::quiet(why),
        Html::default(),
        Html::default(),
        Html::default(),
    ])
}
