//! Applying a tenant role's grants again (`tenant:db-users repair`).

use super::role::{PgRole, PgRoleSettings};
use super::role_admin::RoleAdmin;
use super::role_provision::{ensure_on, verify_withheld};
use super::role_sql;
use crate::backend::{BackendError, BackendResult};

/// Applies the role's grants again (all of them are safe to repeat) and checks, as a create does,
/// that it holds nothing more.
pub(super) async fn regrant(
    server: &impl RoleAdmin,
    tenant_db: &impl RoleAdmin,
    database: &str,
    role: &PgRole,
    settings: &PgRoleSettings,
) -> BackendResult<()> {
    let connect = role_sql::grant_connect(database, role)
        .map_err(|e| BackendError::new(format!("refusing the tenant role: {e}")))?;
    let grants = role_sql::schema_grants(settings.schema(), role)
        .map_err(|e| BackendError::new(format!("refusing the tenant role: {e}")))?;
    ensure_on(tenant_db, database).await?;
    server.execute(connect).await?;
    for grant in grants {
        tenant_db.execute(grant).await?;
    }
    verify_withheld(tenant_db, database, role, settings)
        .await
        .map_err(BackendError::new)
}
