//! The create steps of ADR-0008, one function each (the rollback is in `rollback`). `CREATE
//! DATABASE` cannot run in a transaction, so the database records who made it (see `mark`): a
//! resumed create adopts, and a rollback drops, only a database that does.

use laravel::config::database::ConnectionConfig;
use laravel::db::Migrations;

use super::mark::{self, Claim, DatabaseState};
use super::rows::{self, Stored};
use super::server::{self, Lock};
use super::{PostgresAdminSettings, PostgresTenantAdmin, isolate, route};
use crate::backend::{BackendError, BackendResult};
use crate::identity;
use crate::module_backend::run_locked;
use crate::module_store::sql;
use crate::modules::TenantModules;
use crate::ops::admin::NewTenant;
use crate::ops::admin::rows::connection;
use crate::postgres::manager::check_target;
use crate::postgres::role::{tenant_role_name, tenant_role_twin};
use crate::postgres::role_admin::RoleAdmin;
use crate::postgres::{quoted_pg_identifier, scram};
use crate::tenant::{DatabaseName, TenantId};

fn refused(text: &str) -> BackendError {
    BackendError::new(text)
}

/// Everything about a new tenant that can be refused without asking the server.
pub(super) fn check_request(
    settings: &PostgresAdminSettings,
    new: &NewTenant,
    admin: &server::Endpoint,
) -> BackendResult<()> {
    if settings.central_domains.is_central(&new.domain) {
        return Err(refused("refusing: that domain is a central domain"));
    }
    if new
        .database
        .as_str()
        .eq_ignore_ascii_case(&settings.central_database)
    {
        return Err(refused("refusing: that is the central database"));
    }
    check_target(&settings.database_prefix, new.database.as_str())?;
    let has_user = new.username.as_deref().is_some_and(|u| !u.is_empty());
    if has_user || !new.password.expose().is_empty() {
        return Err(refused(
            "refusing: a PostgreSQL tenant gets a role of its own; give no user or password",
        ));
    }
    if let Some(host) = &new.host
        && !admin.serves(host, None)
    {
        return Err(refused(
            "refusing: that database host is not the admin connection's server",
        ));
    }
    Ok(())
}

/// Step 1. Refuses a name the server already uses, then writes the row.
pub(super) async fn reserve(admin: &PostgresTenantAdmin, new: &NewTenant) -> BackendResult<()> {
    let settings = &admin.settings;
    route::require_postgres_engine().await?;
    let endpoint = server::endpoint(settings)?;
    check_request(settings, new, &endpoint)?;
    let database = new.database.as_str();
    let invalid = |_| refused("refusing: the database name cannot make a role name");
    let first = tenant_role_name(database).map_err(invalid)?;
    let twin = tenant_role_twin(database).map_err(invalid)?;
    isolate::require_central_name(&settings.central_connection, &settings.central_database).await?;
    let conn = server::server(settings)?;
    let central = connection(&settings.central_connection)?;
    let state = mark::database_state(&conn, &central, database, new.id.as_str()).await?;
    if state != DatabaseState::Missing {
        return Err(refused(
            "refusing: a database of that name already exists on the server",
        ));
    }
    for role in [&first, &twin] {
        let exists = conn
            .role_exists(role)
            .await
            .map_err(|_| refused("checking for an existing role failed"))?;
        if exists {
            return Err(BackendError::new(format!(
                "refusing: the role `{role}` already exists; check it and drop it by hand"
            )));
        }
    }
    let placeholder = scram::new_password()?;
    rows::reserve(
        &settings.central_connection,
        new,
        &endpoint.stored()?,
        first.as_str(),
        &placeholder,
    )
    .await
}

/// The checks every later step repeats on the stored row: a create in progress, of this database,
/// on the admin server.
pub(super) fn check_row(
    settings: &PostgresAdminSettings,
    row: &Stored,
    database: &DatabaseName,
) -> BackendResult<()> {
    if !row.provisioning {
        return Err(refused("refusing: the tenant is finished"));
    }
    if !row
        .database
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case(database.as_str()))
    {
        return Err(refused("refusing: the tenant row names another database"));
    }
    server::endpoint(settings)?.require(row)
}

pub(super) async fn database_exists(
    admin: &PostgresTenantAdmin,
    database: &DatabaseName,
) -> BackendResult<bool> {
    server::manager(&admin.settings)?
        .exists(database.as_str())
        .await
        .map_err(|_| refused("checking for the tenant database failed"))
}

pub(super) async fn owns_database(
    admin: &PostgresTenantAdmin,
    row: &Stored,
    database: &DatabaseName,
) -> BackendResult<bool> {
    check_row(&admin.settings, row, database)?;
    let conn = server::server(&admin.settings)?;
    let central = connection(&admin.settings.central_connection)?;
    let state = mark::database_state(&conn, &central, database.as_str(), &row.id).await?;
    Ok(matches!(
        state,
        DatabaseState::Ours | DatabaseState::Unsealed
    ))
}

/// Step 2. `CREATE DATABASE` refusing connections, `PUBLIC` revoked, the mark, then open.
pub(super) async fn create_database(
    admin: &PostgresTenantAdmin,
    row: &Stored,
    database: &DatabaseName,
) -> BackendResult<()> {
    let settings = &admin.settings;
    check_row(settings, row, database)?;
    let lock = Lock::take(settings, database.as_str()).await?;
    let out = make(settings, row, database.as_str()).await;
    lock.release().await;
    out
}

async fn make(settings: &PostgresAdminSettings, row: &Stored, database: &str) -> BackendResult<()> {
    let manager = server::manager(settings)?;
    let id =
        TenantId::new(row.id.as_str()).map_err(|_| refused("the stored tenant id is invalid"))?;
    let central = connection(&settings.central_connection)?;
    let limit = proof_of(&central, &id).await?;
    let comment = comment_on(database, &id, limit)?;
    manager
        .create_closed(database, Some(limit))
        .await
        .map_err(|_| {
            refused("creating the tenant database failed; if it now exists, run the command again")
        })?;
    if server::server(settings)?.execute(comment).await.is_err() {
        return Err(match manager.drop(database).await {
            Ok(()) => refused("marking the new database failed, so it was dropped again"),
            Err(_) => refused("marking the new database failed; run the command again"),
        });
    }
    manager
        .open(database)
        .await
        .map_err(|_| refused("opening the new database failed; run the command again"))
}

/// The proof of the create in progress.
async fn proof_of(central: &laravel::db::Connection, id: &TenantId) -> BackendResult<i32> {
    match mark::claim(central, id.as_str()).await? {
        Claim::Unfinished(Some(proof)) => Ok(proof),
        _ => Err(refused("refusing: the tenant row is not being created")),
    }
}

/// The mark's text holds a validated tenant id and a number, so it cannot end the literal.
pub(super) fn comment_on(database: &str, id: &TenantId, proof: i32) -> BackendResult<String> {
    let name = quoted_pg_identifier(database).map_err(|_| refused("invalid database name"))?;
    Ok(format!(
        "COMMENT ON DATABASE {name} IS '{}'",
        mark::mark(id.as_str(), proof)
    ))
}

/// Step 3. The tenant's enabled modules, run as the admin, who owns the tables. Safe to repeat.
pub(super) async fn migrate_database(
    admin: &PostgresTenantAdmin,
    row: &Stored,
    database: &DatabaseName,
) -> BackendResult<()> {
    let settings = &admin.settings;
    check_row(settings, row, database)?;
    let keys = sql::stored(&settings.central_connection, &row.id)
        .await
        .map_err(|error| {
            tracing::error!(%error, "reading the tenant's modules failed");
            refused("reading the tenant's modules failed")
        })?
        .ok_or_else(|| refused("refusing: the tenant row is gone"))?;
    let modules = TenantModules::from_selection(&admin.catalog, keys.iter().map(String::as_str))
        .map_err(|_| refused("the tenant's modules do not match the catalog"))?;
    let set = admin
        .modules
        .for_tenant(&admin.catalog, &modules)
        .map_err(|e| {
            BackendError::new(format!("the tenant's migration set cannot be built: {e}"))
        })?;
    let lock = Lock::take(settings, database.as_str()).await?;
    let out = run_migrations(settings, &row.id, database, &set).await;
    lock.release().await;
    out
}

/// Finishes a database whose create stopped before the mark or before it was opened.
async fn finish_database(
    settings: &PostgresAdminSettings,
    tenant: &str,
    database: &str,
) -> BackendResult<()> {
    let conn = server::server(settings)?;
    let central = connection(&settings.central_connection)?;
    let manager = server::manager(settings)?;
    match mark::database_state(&conn, &central, database, tenant).await? {
        DatabaseState::Ours => {}
        DatabaseState::Unsealed => {
            let id =
                TenantId::new(tenant).map_err(|_| refused("the stored tenant id is invalid"))?;
            manager
                .close(database)
                .await
                .map_err(|_| refused("closing the tenant database to PUBLIC failed"))?;
            let proof = proof_of(&central, &id).await?;
            conn.execute(comment_on(database, &id, proof)?)
                .await
                .map_err(|_| refused("marking the tenant database failed"))?;
        }
        DatabaseState::Missing | DatabaseState::Unmarked => {
            return Err(refused(
                "refusing: the database does not carry this tenant's mark",
            ));
        }
    }
    manager
        .open(database)
        .await
        .map_err(|_| refused("opening the tenant database failed"))
}

async fn run_migrations(
    settings: &PostgresAdminSettings,
    tenant: &str,
    database: &DatabaseName,
    set: &Migrations,
) -> BackendResult<()> {
    finish_database(settings, tenant, database.as_str()).await?;
    let config = server::config_for(settings, database.as_str())?;
    write_identity(config.clone(), tenant).await?;
    // The same lock as `tenant:migrate`, so the two never apply one migration twice.
    run_locked(config, set).await
}

/// The mark that requests and commands check ([`crate::identity`]), before the first migration and
/// with the setting on or off. The comment `mark` writes proves the create, and a tenant's login
/// would need a query of its own for it.
async fn write_identity(config: ConnectionConfig, tenant: &str) -> BackendResult<()> {
    let id = TenantId::new(tenant).map_err(|_| refused("the stored tenant id is invalid"))?;
    let connection = laravel::db::manager()
        .connect(config.max_connections(1))
        .map_err(|_| refused("opening the tenant database failed"))?;
    let written = identity::write_mark(&connection, &id).await;
    connection.close().await;
    written.map_err(|error| BackendError::new(format!("refusing: {error}")))
}

#[cfg(test)]
mod tests;
