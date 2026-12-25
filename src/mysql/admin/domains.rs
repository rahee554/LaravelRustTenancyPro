//! A tenant's rows in the central `domains` table. No tenant database is touched, so the engine of
//! the tenant's own database does not matter here.

use crate::backend::{BackendError, BackendResult};
use crate::domain::Domain;
use crate::ops::admin::{DomainInsert, DomainSet};
use crate::tenant::TenantId;

use crate::mysql::central::{connection, fail, fetch_row};
use crate::mysql::settings::MysqlSettings;

const LIST: &str = "SELECT domain FROM domains WHERE tenant_id = ? ORDER BY domain";
const PRIMARY: &str =
    "SELECT domain FROM domains WHERE tenant_id = ? AND is_primary = TRUE ORDER BY domain";
const INSERT: &str =
    "INSERT INTO domains (domain, tenant_id, created_at, updated_at) VALUES (?, ?, NOW(), NOW())";
const OWNER: &str = "SELECT tenant_id FROM domains WHERE domain = ?";
/// Scoped to the tenant, so one tenant can never remove another's domain.
const DELETE: &str = "DELETE FROM domains WHERE tenant_id = ? AND domain = ?";
const LOCK: &str = "SELECT domain FROM domains WHERE tenant_id = ? AND domain = ? FOR UPDATE";
/// One statement, so there is never a moment with two primary domains.
const MARK: &str =
    "UPDATE domains SET is_primary = (domain = ?), updated_at = NOW() WHERE tenant_id = ?";

pub(super) async fn list(
    settings: &MysqlSettings,
    id: &TenantId,
) -> BackendResult<Option<DomainSet>> {
    let conn = connection(&settings.central_connection)?;
    if fetch_row(&conn, id.as_str()).await?.is_none() {
        return Ok(None);
    }
    let rows = conn
        .query(LIST)
        .bind(id.as_str())
        .use_write_connection()
        .select()
        .await
        .map_err(|e| fail("reading the tenant's domains failed", e))?;
    let all = rows
        .iter()
        .map(|row| row.try_get::<String>("domain"))
        .collect::<laravel::Result<Vec<_>>>()
        .map_err(|e| fail("reading the tenant's domains failed", e))?;
    let primary = conn
        .query(PRIMARY)
        .bind(id.as_str())
        .use_write_connection()
        .scalar::<String>()
        .await
        .map_err(|e| fail("reading the primary domain failed", e))?;
    Ok(Some(DomainSet { all, primary }))
}

pub(super) async fn insert(
    settings: &MysqlSettings,
    id: &TenantId,
    domain: &Domain,
) -> BackendResult<DomainInsert> {
    if settings.central_domains.is_central(domain) {
        return Err(BackendError::new("refusing: a central domain"));
    }
    let conn = connection(&settings.central_connection)?;
    let inserted = conn
        .query(INSERT)
        .bind(domain.as_str())
        .bind(id.as_str())
        .insert()
        .await;
    match inserted {
        Ok(_) => Ok(DomainInsert::Added),
        Err(e) if laravel::db::is_unique_violation(&e) => {
            let owner = conn
                .query(OWNER)
                .bind(domain.as_str())
                .use_write_connection()
                .scalar::<String>()
                .await
                .map_err(|e| fail("looking up the domain failed", e))?;
            Ok(if owner.as_deref() == Some(id.as_str()) {
                DomainInsert::AlreadyOwn
            } else {
                DomainInsert::Taken
            })
        }
        Err(e) => Err(fail("adding the domain failed", e)),
    }
}

pub(super) async fn delete(
    settings: &MysqlSettings,
    id: &TenantId,
    domain: &Domain,
) -> BackendResult<bool> {
    let conn = connection(&settings.central_connection)?;
    let removed = conn
        .query(DELETE)
        .bind(id.as_str())
        .bind(domain.as_str())
        .delete()
        .await
        .map_err(|e| fail("removing the domain failed", e))?;
    Ok(removed > 0)
}

pub(super) async fn set_primary(
    settings: &MysqlSettings,
    id: &TenantId,
    domain: &Domain,
) -> BackendResult<bool> {
    let conn = connection(&settings.central_connection)?;
    conn.transaction(async |tx| {
        let found = tx
            .query(LOCK)
            .bind(id.as_str())
            .bind(domain.as_str())
            .scalar::<String>()
            .await?;
        if found.is_none() {
            return Ok(false);
        }
        tx.query(MARK)
            .bind(domain.as_str())
            .bind(id.as_str())
            .update()
            .await?;
        Ok(true)
    })
    .await
    .map_err(|e| fail("setting the primary domain failed", e))
}
