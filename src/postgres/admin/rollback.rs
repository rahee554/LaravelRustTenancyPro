//! The rollback of a create: drops the database this create made, then the tenant's marked roles.

use super::mark::{self, DatabaseState};
use super::rows::{self, Stored};
use super::server::{self, Lock};
use super::{PostgresAdminSettings, PostgresTenantAdmin, create, roles};
use crate::backend::{BackendError, BackendResult};
use crate::ops::admin::rows::{connection, failed};
use crate::tenant::{DatabaseName, TenantId};

fn refused(text: &str) -> BackendError {
    BackendError::new(text)
}

pub(super) async fn drop_database(
    admin: &PostgresTenantAdmin,
    row: &Stored,
    database: &DatabaseName,
) -> BackendResult<()> {
    let settings = &admin.settings;
    create::check_row(settings, row, database)?;
    let id = TenantId::new(row.id.as_str()).map_err(|_| refused("the stored id is invalid"))?;
    let lock = Lock::take(settings, database.as_str()).await?;
    let out = remove_unfinished(settings, &id, database).await;
    lock.release().await;
    out
}

/// The row is read again and stays locked until the database is gone: another run of the same
/// create may have finished the tenant, and a finished tenant's database is never rolled back.
async fn remove_unfinished(
    settings: &PostgresAdminSettings,
    id: &TenantId,
    database: &DatabaseName,
) -> BackendResult<()> {
    let central = connection(&settings.central_connection)?;
    central
        .transaction(async |_| {
            server::keep_idle(&central).await?;
            Ok(async {
                let row = rows::locked(&central, id)
                    .await?
                    .ok_or_else(|| refused("refusing: the tenant row is gone"))?;
                create::check_row(settings, &row, database)?;
                remove(settings, &central, &row.id, database).await
            }
            .await)
        })
        .await
        .map_err(failed("rolling back the tenant database"))?
}

async fn remove(
    settings: &PostgresAdminSettings,
    central: &laravel::db::Connection,
    tenant: &str,
    database: &DatabaseName,
) -> BackendResult<()> {
    let conn = server::server(settings)?;
    let claim = mark::claim(central, tenant).await?;
    match mark::database_state(&conn, central, database.as_str(), tenant).await? {
        DatabaseState::Unmarked => {
            return Err(refused(
                "refusing: the database does not carry this tenant's mark",
            ));
        }
        DatabaseState::Ours | DatabaseState::Unsealed => {
            roles::allow_signals(&conn, database, claim).await?;
            server::manager(settings)?
                .drop(database.as_str())
                .await
                .map_err(|_| refused("dropping the tenant database failed"))?;
        }
        DatabaseState::Missing => {}
    }
    roles::remove_marked(&conn, None, database, claim, &settings.roles).await
}
