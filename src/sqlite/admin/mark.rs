//! The mark ([`crate::identity`]) in the file of a tenant that is created or dropped.

use std::sync::Arc;

use laravel::config::database::ConnectionConfig;

use super::files;
use crate::backend::{BackendError, BackendResult};
use crate::config::TenancyConfig;
use crate::identity::{MarkAction, MarkState, admission, required};
use crate::middleware::{ConnectionSettings, TenantEngine};
use crate::secret::Secret;
use crate::sqlite::SqliteDirectory;
use crate::sqlite::mark::Index;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

fn opened(
    directory: &Arc<SqliteDirectory>,
    id: &TenantId,
    database: &DatabaseName,
) -> BackendResult<(ConnectionConfig, TenantDatabase)> {
    let tenant = Tenant {
        id: id.clone(),
        status: TenantStatus::Inactive,
        database: TenantDatabase::new("", database.clone(), "", Secret::new(""))
            .on_engine(crate::pool::ConnectionEngine::Sqlite),
    };
    let config = laravel::config()
        .get::<TenancyConfig>()
        .cloned()
        .unwrap_or_default();
    let config = TenantEngine::Sqlite(Arc::clone(directory))
        .connection_config(&ConnectionSettings::from_config(&config), &tenant, 1)
        .map_err(|_| BackendError::new("the tenant's database settings are invalid"))?;
    Ok((config, tenant.database))
}

/// Marks the file of the tenant that is being created.
pub(super) async fn write(
    directory: &Arc<SqliteDirectory>,
    id: &TenantId,
    database: &DatabaseName,
) -> BackendResult<()> {
    let (config, place) = opened(directory, id, database)?;
    let state = admission::mark_over(config, id, &place, MarkAction::Write).await?;
    admission::created(&state)
}

/// Refuses to drop a file with the mark of another tenant, or, with the setting on, one without a
/// mark (`unfinished` lets that pass) and one that is locked or that SQLite cannot read, because
/// nothing says whose it is. A file that is gone passes. Changes none of the tenant's files.
pub(super) async fn refuse_other(
    directory: &Arc<SqliteDirectory>,
    id: &TenantId,
    database: &DatabaseName,
    unfinished: bool,
) -> BackendResult<()> {
    if !files::exists(directory, id, database)? {
        return Ok(());
    }
    let file = files::place(directory, id, database)?;
    match admission::in_file(file, id, Index::Keep).await {
        Ok(MarkState::Missing) if unfinished => Ok(()),
        Ok(state) => admission::allowed(&state),
        Err(error) if required() => Err(error),
        Err(_) => Ok(()),
    }
}
