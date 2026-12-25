//! The create steps of ADR-0008, one method each, and the rollback steps.
//!
//! `ops::admin::create_tenant` decides the order and the rollback. Each function here does one
//! thing. The last step is in [`super::finish`].

use laravel::db::{AssertSqlSafe, Connection};

use crate::backend::{BackendError, BackendResult, TenancyBackend};
use crate::database_mode::DatabaseMode;
use crate::identity::{MarkAction, admission};
use crate::ops::admin::NewTenant;
use crate::plan::Target;
use crate::tenant::{DatabaseName, TenantId};

use crate::mysql::backend::MysqlBackend;
use crate::mysql::central::{connection, fail};
use crate::mysql::engine::ensure_placeable;
use crate::mysql::settings::MysqlSettings;
use crate::mysql::sql;
use crate::mysql::user::refuse_mariadb;

use super::guard::{creating, database_on_admin_server, mark_database_made};
use super::plan::{plan_create, wants_user};
use super::target::{AdminTarget, admin_target, registered_engine};
use super::unfinished::drop_while_unfinished;

const INSERT_TENANT: &str = "INSERT INTO tenants \
    (id, `database`, status, database_mode, db_host, db_engine, db_username, db_password, \
     provisioning, created_at, updated_at) \
     VALUES (?, ?, 'inactive', ?, ?, ?, ?, ?, 1, NOW(), NOW())";

const INSERT_DOMAIN: &str =
    "INSERT INTO domains (domain, tenant_id, created_at, updated_at) VALUES (?, ?, NOW(), NOW())";

/// New tenants get a database of their own (ADR-0006).
fn dedicated(settings: &MysqlSettings) -> bool {
    settings.new_tenant_mode == DatabaseMode::Dedicated
}

/// Runs `f` with a detached admin connection to `target` and closes it afterwards.
pub(super) async fn with_admin<T>(
    settings: &MysqlSettings,
    target: &AdminTarget,
    f: impl AsyncFnOnce(&Connection) -> BackendResult<T>,
) -> BackendResult<T> {
    let admin = target.connect(settings)?;
    let out = match target.confirm(&admin).await {
        Ok(()) => f(&admin).await,
        Err(refused) => Err(refused),
    };
    admin.close().await;
    out
}

/// Step 1. Validates, then inserts the inactive, provisioning row and its first domain in one
/// transaction. The unique keys are the authority on duplicates; a violation leaves nothing.
pub(super) async fn reserve(settings: &MysqlSettings, new: &NewTenant) -> BackendResult<()> {
    let target = if dedicated(settings) {
        let server = new.host.as_deref().unwrap_or(&settings.server.host);
        Some(admin_target(settings, server).await?)
    } else {
        None
    };
    // The engine of the registered server the tenant is placed on; `None` keeps the
    // application's default. Refused here when the tenant would be on another engine than MySQL or
    // MariaDB, or on one the application has not configured.
    let engine = match &target {
        Some(target) => registered_engine(settings, &target.endpoint).await,
        None => None,
    };
    if target.is_some() {
        ensure_placeable(engine).await?;
    }
    let plan = plan_create(settings, new, target.as_ref().map(|t| &t.endpoint))?;
    // MariaDB cannot make the per-tenant user (ADR-0005 amendment). Refused here, before the row,
    // the database or any migration is written, so a refused create leaves nothing behind.
    if let Some(target) = &target
        && wants_user(settings, plan.mode, plan.username.as_deref())
    {
        with_admin(settings, target, async |admin| refuse_mariadb(admin).await).await?;
    }
    let registered = target.as_ref().and_then(AdminTarget::registered_address);
    let database = (plan.mode == DatabaseMode::Dedicated).then(|| new.database.as_str().to_owned());
    let password = plan.password.as_ref().map(|p| p.expose().to_owned());
    let conn = connection(&settings.central_connection)?;
    conn.transaction(async |tx| {
        // Holds the server's row until the tenant is stored, so it cannot be removed meanwhile.
        if let Some(address) = &registered {
            let server = tx
                .query("SELECT name FROM database_servers WHERE address = ? FOR UPDATE")
                .bind(address.as_str())
                .select_one()
                .await?;
            if server.is_none() {
                return Err(laravel::Error::msg("the database server was removed"));
            }
        }
        tx.query(INSERT_TENANT)
            .bind(new.id.as_str())
            .bind(database.clone())
            .bind(plan.mode.as_str())
            .bind(plan.host.clone())
            .bind(engine.map(|engine| engine.as_str().to_owned()))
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
    let target = database_on_admin_server(settings, name).await?;
    with_admin(settings, &target, async |admin| {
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
    let target = creating(settings, new).await?;
    with_admin(settings, &target, async |admin| {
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

/// Step 2 for a pre-created database (`src/pending/`): no `CREATE DATABASE`, only the record in the
/// row that this create made the database its own, after the same checks as
/// [`create_database`].
pub(super) async fn adopt_database(settings: &MysqlSettings, new: &NewTenant) -> BackendResult<()> {
    if !dedicated(settings) {
        return Err(BackendError::new(
            "refusing: a default-mode tenant has no database of its own",
        ));
    }
    creating(settings, new).await?;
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
    // Before the first migration, with the setting on or off.
    let marked = backend.database_mark(&new.id, MarkAction::Write).await?;
    admission::created(&marked)?;
    let target = Target::Tenant(new.id.as_str().to_owned());
    let expected = backend.expected_migrations(&target).await?;
    let recorded = backend.recorded_migrations(&target).await?;
    let pending: Vec<String> = expected
        .into_iter()
        .filter(|n| !recorded.contains(n))
        .collect();
    backend.apply_migrations(&target, &pending).await
}

/// Rollback. `DROP DATABASE IF EXISTS`, then the row stops recording it as made (L8); nothing to do
/// for a default-mode tenant. Refused unless the row naming the database lives on the admin server
/// (H1) and is still provisioning; the database is then reported as left.
pub(super) async fn drop_database(
    settings: &MysqlSettings,
    name: &DatabaseName,
) -> BackendResult<()> {
    if !dedicated(settings) {
        return Ok(());
    }
    let target = database_on_admin_server(settings, name).await?;
    // The connection is opened before the row is locked and is not part of that transaction.
    with_admin(settings, &target, async |admin| {
        drop_while_unfinished(settings, name, async || {
            admin
                .query(AssertSqlSafe(sql::drop_database(name)))
                .statement()
                .await
                .map(|_| ())
                .map_err(|e| fail("dropping the tenant database failed", e))
        })
        .await
    })
    .await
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
