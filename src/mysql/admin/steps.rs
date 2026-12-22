//! The create steps of ADR-0008, one method each, and the rollback steps.
//!
//! `ops::admin::create_tenant` decides the order and the rollback. Each function here does one
//! thing, with one exception that ADR-0005 names: `finish_create` also makes the limited database
//! user when the operator opted in, because the port has no later step and the user must exist
//! before the tenant is activated. It drops that user again if recording it fails.

use laravel::db::{AssertSqlSafe, Connection};

use crate::backend::{BackendError, BackendResult, TenancyBackend};
use crate::database_mode::DatabaseMode;
use crate::ops::admin::NewTenant;
use crate::plan::Target;
use crate::tenant::{DatabaseName, TenantId};

use crate::mysql::backend::MysqlBackend;
use crate::mysql::central::{connection, fail, fetch_row};
use crate::mysql::settings::MysqlSettings;
use crate::mysql::sql;
use crate::mysql::user::{create_limited_user, detached, drop_user, refuse_mariadb};

use super::endpoint::admin_endpoint;
use super::guard::{
    creating, database_on_admin_server, mark_database_made, on_admin_server, unmark_database_made,
};
use super::plan::{plan_create, wants_user};

const INSERT_TENANT: &str = "INSERT INTO tenants \
    (id, `database`, status, database_mode, db_host, db_username, db_password, provisioning, \
     created_at, updated_at) VALUES (?, ?, 'inactive', ?, ?, ?, ?, 1, NOW(), NOW())";

const INSERT_DOMAIN: &str =
    "INSERT INTO domains (domain, tenant_id, created_at, updated_at) VALUES (?, ?, NOW(), NOW())";

/// New tenants get a database of their own (ADR-0006).
fn dedicated(settings: &MysqlSettings) -> bool {
    settings.new_tenant_mode == DatabaseMode::Dedicated
}

/// Runs `f` with a detached admin connection and closes it afterwards.
async fn with_admin<T>(
    settings: &MysqlSettings,
    f: impl AsyncFnOnce(&Connection) -> BackendResult<T>,
) -> BackendResult<T> {
    let admin = detached(&settings.admin_connection)?;
    let out = f(&admin).await;
    admin.close().await;
    out
}

/// Step 1. Validates, then inserts the inactive, provisioning row and its first domain in one
/// transaction. The unique keys are the authority on duplicates; a violation leaves nothing.
pub(super) async fn reserve(settings: &MysqlSettings, new: &NewTenant) -> BackendResult<()> {
    let admin = if dedicated(settings) {
        Some(admin_endpoint(settings)?)
    } else {
        None
    };
    let plan = plan_create(settings, new, admin.as_ref())?;
    // MariaDB cannot make the per-tenant user (ADR-0005 amendment). Refused here, before the row,
    // the database or any migration is written, so a refused create leaves nothing behind.
    if wants_user(settings, plan.mode, plan.username.as_deref()) {
        with_admin(settings, async |admin| refuse_mariadb(admin).await).await?;
    }
    let database = (plan.mode == DatabaseMode::Dedicated).then(|| new.database.as_str().to_owned());
    let password = plan.password.as_ref().map(|p| p.expose().to_owned());
    let conn = connection(&settings.central_connection)?;
    conn.transaction(async |tx| {
        tx.query(INSERT_TENANT)
            .bind(new.id.as_str())
            .bind(database.clone())
            .bind(plan.mode.as_str())
            .bind(plan.host.clone())
            .bind(plan.username.clone())
            .bind(password.clone())
            .insert()
            .await?;
        tx.query(INSERT_DOMAIN)
            .bind(new.domain.as_str())
            .bind(new.id.as_str())
            .insert()
            .await?;
        Ok(())
    })
    .await
    .map_err(|e| {
        let what = if laravel::db::is_unique_violation(&e) {
            "the tenant id, domain or database already exists"
        } else {
            "registering the tenant failed"
        };
        fail(what, e)
    })
}

/// Whether the row still carries the provisioning marker.
pub(super) async fn provisioning(settings: &MysqlSettings, id: &TenantId) -> BackendResult<bool> {
    let conn = connection(&settings.central_connection)?;
    let flag = conn
        .query("SELECT provisioning FROM tenants WHERE id = ?")
        .bind(id.as_str())
        .use_write_connection()
        .scalar::<i64>()
        .await
        .map_err(|e| fail("reading the provisioning marker failed", e))?;
    Ok(flag.is_some_and(|f| f != 0))
}

/// Whether a database of this name exists. Read on the admin connection, which can see every
/// schema; a limited account would not see schemas it has no privilege on. Refused unless the
/// tenant naming it lives on the admin server, or the answer would describe another server (H1).
pub(super) async fn database_exists(
    settings: &MysqlSettings,
    name: &DatabaseName,
) -> BackendResult<bool> {
    if !dedicated(settings) {
        return Ok(false);
    }
    database_on_admin_server(settings, name).await?;
    with_admin(settings, async |admin| {
        admin
            .query("SELECT 1 FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?")
            .bind(name.as_str())
            .use_write_connection()
            .scalar::<i64>()
            .await
            .map(|found| found.is_some())
            .map_err(|e| fail("checking for the tenant database failed", e))
    })
    .await
}

/// Step 2. `CREATE DATABASE`; it fails if the database exists. Then records in the row that this
/// create made it, so a resumed create adopts only its own database (L8). Refused unless the row
/// lives on the admin server (H1). A default-mode tenant has no database, so this does nothing.
pub(super) async fn create_database(
    settings: &MysqlSettings,
    new: &NewTenant,
) -> BackendResult<()> {
    if !dedicated(settings) {
        return Ok(());
    }
    creating(settings, new).await?;
    with_admin(settings, async |admin| {
        admin
            .query(AssertSqlSafe(sql::create_database(&new.database)))
            .statement()
            .await
            .map(|_| ())
            .map_err(|e| fail("creating the tenant database failed", e))
    })
    .await?;
    mark_database_made(settings, new).await
}

/// Step 3. Runs the tenant's migrations (its enabled modules, core for a new tenant) with the
/// backend, under the per-target lock. Repeating it applies only what is missing.
pub(super) async fn migrate_database(
    backend: &MysqlBackend,
    settings: &MysqlSettings,
    new: &NewTenant,
) -> BackendResult<()> {
    if !dedicated(settings) {
        return Ok(());
    }
    let target = Target::Tenant(new.id.as_str().to_owned());
    let expected = backend.expected_migrations(&target).await?;
    let recorded = backend.recorded_migrations(&target).await?;
    let pending: Vec<String> = expected
        .into_iter()
        .filter(|n| !recorded.contains(n))
        .collect();
    backend.apply_migrations(&target, &pending).await
}

/// Step 4. Makes the limited user when opted in, stores its credentials with the row and clears the
/// provisioning marker, in one statement. The tenant stays `inactive`.
pub(super) async fn finish_create(settings: &MysqlSettings, id: &TenantId) -> BackendResult<()> {
    let conn = connection(&settings.central_connection)?;
    let row = fetch_row(&conn, id.as_str())
        .await?
        .ok_or_else(|| BackendError::new("the tenant row to finish does not exist"))?;
    let mode = row
        .mode()
        .map_err(|e| fail("tenant cannot be finished", e))?;
    let name = row.database.as_deref().map(DatabaseName::new).transpose();
    let name = name.map_err(|_| BackendError::new("the stored database name is invalid"))?;

    let mut user = None;
    if let (true, Some(name)) = (wants_user(settings, mode, row.username.as_deref()), &name) {
        on_admin_server(settings, &row)?;
        user = Some(
            with_admin(settings, async |admin| {
                create_limited_user(admin, name, &settings.db_users).await
            })
            .await?,
        );
    }
    // The account host is stored with the account, so `tenant:drop` removes exactly that account
    // (security review M2). An operator-supplied user has no stored host and is never dropped.
    let (username, password, user_host) = match &user {
        Some(u) => (
            Some(u.user.as_str().to_owned()),
            Some(u.password.expose().to_owned()),
            Some(u.host.as_str().to_owned()),
        ),
        None => (
            row.username.clone(),
            row.password.clone(),
            row.user_host.clone(),
        ),
    };
    let saved = conn
        .query(
            "UPDATE tenants SET db_username = ?, db_password = ?, db_user_host = ?, \
             provisioning = 0, updated_at = NOW() WHERE id = ?",
        )
        .bind(username)
        .bind(password)
        .bind(user_host)
        .bind(id.as_str())
        .update()
        .await
        .map_err(|e| fail("clearing the provisioning marker failed", e));
    match (saved, user) {
        (Ok(_), _) => Ok(()),
        (Err(e), Some(u)) => {
            let undone = with_admin(settings, async |admin| {
                drop_user(admin, &u.user, &u.host).await
            })
            .await;
            Err(match undone {
                Ok(()) => e,
                Err(_) => BackendError::new(format!(
                    "{e}; the database user `{}` was left behind, drop it by hand",
                    u.user.as_str()
                )),
            })
        }
        (Err(e), None) => Err(e),
    }
}

/// Rollback. `DROP DATABASE IF EXISTS`, then the row stops recording it as made (L8); nothing to do
/// for a default-mode tenant. Refused unless the row naming the database lives on the admin server
/// (H1); the database is then reported as left.
pub(super) async fn drop_database(
    settings: &MysqlSettings,
    name: &DatabaseName,
) -> BackendResult<()> {
    if !dedicated(settings) {
        return Ok(());
    }
    database_on_admin_server(settings, name).await?;
    with_admin(settings, async |admin| {
        admin
            .query(AssertSqlSafe(sql::drop_database(name)))
            .statement()
            .await
            .map(|_| ())
            .map_err(|e| fail("dropping the tenant database failed", e))
    })
    .await?;
    unmark_database_made(settings, name).await
}

/// Rollback. Removes the row `reserve` wrote, but only while it is still provisioning, so a
/// finished tenant is never deleted by a late rollback. Its domains go with it (cascade).
pub(super) async fn release(settings: &MysqlSettings, id: &TenantId) -> BackendResult<()> {
    let conn = connection(&settings.central_connection)?;
    conn.query("DELETE FROM tenants WHERE id = ? AND provisioning <> 0")
        .bind(id.as_str())
        .delete()
        .await
        .map(|_| ())
        .map_err(|e| fail("removing the provisioning row failed", e))
}

#[cfg(test)]
mod tests;
