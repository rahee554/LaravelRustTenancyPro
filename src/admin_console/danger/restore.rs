//! Putting a backup in the place of a tenant's data.

use super::{is_stopped, seen};
use crate::admin_console::registry::TenantRow;
use crate::backups::list::{self, BackupFile};
use crate::tenant::TenantId;

/// Why nothing can be restored now.
pub(crate) const ACTIVE: &str = "This tenant is active. Suspend it first, so that nobody writes \
    to the data while it is replaced.";

pub(crate) struct Plan {
    pub(crate) tenant: TenantRow,
    pub(crate) file: BackupFile,
    pub(crate) blocked: Option<&'static str>,
    pub(crate) seen: String,
}

/// `None` when `file` is not one of the tenant's backups as [`list`](mod@list) finds them now. Only
/// a name from that list is ever used, never the text of a request.
pub(crate) async fn plan(tenant: TenantRow, file: &str) -> laravel::Result<Option<Plan>> {
    let Ok(id) = TenantId::new(&tenant.id) else {
        return Ok(None);
    };
    let files = list::list(&id).await?;
    let Some(file) = files.into_iter().find(|known| known.name == file) else {
        return Ok(None);
    };
    let seen = seen([
        tenant.id.as_str(),
        &tenant.status,
        tenant.database.as_deref().unwrap_or_default(),
        &file.name,
        &file.bytes.to_string(),
        &file.modified.to_string(),
        if file.manifest { "1" } else { "0" },
    ]);
    Ok(Some(Plan {
        blocked: (!is_stopped(&tenant.status)).then_some(ACTIVE),
        tenant,
        file,
        seen,
    }))
}
