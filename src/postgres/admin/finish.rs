//! Step 4: the tenant's own role, the isolation check, and the end of the provisioning state.
//!
//! A run that stopped after `CREATE ROLE` left a marked role whose password nobody knows. It was
//! made by this create (`reserve` refused an existing one), so it is dropped and made again.

use super::mark::{self, Claim, DatabaseState};
use super::rows::{self, Stored};
use super::server::{self, Lock};
use super::{PostgresAdminSettings, PostgresTenantAdmin, create, isolate, roles};
use crate::backend::{BackendError, BackendResult};
use crate::db_users::{Login, marker, try_login};
use crate::ops::admin::rows::{connection, failed};
use crate::postgres::comment_mark::with_proof;
use crate::postgres::role::{ProvisionedRole, tenant_role_name, tenant_role_twin};
use crate::postgres::role_admin::RoleAdmin;
use crate::postgres::role_provision::create_role_named;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

fn refused(text: &str) -> BackendError {
    BackendError::new(text)
}

pub(super) async fn finish_create(admin: &PostgresTenantAdmin, row: Stored) -> BackendResult<()> {
    let settings = &admin.settings;
    if !row.provisioning {
        return Ok(());
    }
    let database = row
        .database
        .as_deref()
        .and_then(|d| DatabaseName::new(d).ok())
        .ok_or_else(|| refused("the stored database name is invalid"))?;
    let id = TenantId::new(row.id.as_str()).map_err(|_| refused("the stored id is invalid"))?;
    let mut lock = Lock::take(settings, database.as_str()).await?;
    let out = locked(settings, &id, &database, &mut lock).await;
    lock.release().await;
    out
}

async fn locked(
    settings: &PostgresAdminSettings,
    id: &TenantId,
    database: &DatabaseName,
    lock: &mut Lock,
) -> BackendResult<()> {
    // Read again: another run may have finished while this one waited.
    let row = rows::by_id(&settings.central_connection, id)
        .await?
        .ok_or_else(|| refused("the tenant row to finish does not exist"))?;
    if !row.provisioning {
        return Ok(());
    }
    create::check_row(settings, &row, database)?;
    let conn = server::server(settings)?;
    let central = connection(&settings.central_connection)?;
    let state = mark::database_state(&conn, &central, database.as_str(), &row.id).await?;
    if state != DatabaseState::Ours {
        return Err(refused(
            "refusing: the database does not carry this tenant's mark",
        ));
    }
    let inside = server::inside(settings, database.as_str())?;
    let made = provision(settings, &row, database, &conn, &inside, lock).await;
    let out = match made {
        Ok(made) => record(settings, id, database, &made, &conn, &inside, lock).await,
        Err(cause) => undo_unfinished(settings, id, database, &conn, &inside, lock, cause).await,
    };
    inside.close().await;
    out
}

/// Makes the role and proves it. Anything it leaves behind on `Err` is removed by the caller.
async fn provision(
    settings: &PostgresAdminSettings,
    row: &Stored,
    database: &DatabaseName,
    conn: &laravel::db::Connection,
    inside: &laravel::db::Connection,
    lock: &mut Lock,
) -> BackendResult<ProvisionedRole> {
    let name = database.as_str();
    let invalid = |_| refused("refusing: the database name cannot make a role name");
    let first = tenant_role_name(name).map_err(invalid)?;
    let twin = tenant_role_twin(name).map_err(invalid)?;
    let central = connection(&settings.central_connection)?;
    let claim = mark::claim(&central, &row.id).await?;
    let Claim::Unfinished(Some(proof)) = claim else {
        return Err(refused("refusing: the tenant row is not being created"));
    };
    if !lock.held().await {
        return Err(refused("the tenant's lock was lost; run the command again"));
    }
    roles::remove_marked(conn, Some(inside), database, claim, &settings.roles).await?;
    let exists = conn
        .role_exists(&first)
        .await
        .map_err(|_| refused("checking for an existing role failed"))?;
    if exists {
        return Err(BackendError::new(format!(
            "refusing: the role `{first}` exists and this create did not make it"
        )));
    }
    let mark = with_proof(&marker(database), proof);
    let made = create_role_named(
        conn,
        inside,
        name,
        first.clone(),
        Some(&mark),
        &settings.roles,
    )
    .await
    .map_err(|_| {
        refused(
            "creating the tenant role with limited rights failed (on PostgreSQL 14 and older see \
             ADR-0010)",
        )
    })?;
    isolate::require_central_name(&settings.central_connection, &settings.central_database).await?;
    isolate::verify(
        conn,
        &isolate::Subject {
            database: name,
            role: &first,
            twin: &twin,
            prefix: &settings.database_prefix,
            central: &settings.central_database,
        },
    )
    .await?;
    login(settings, row, database, &made).await?;
    Ok(made)
}

/// The role logs in to its own database the way a request will.
async fn login(
    settings: &PostgresAdminSettings,
    row: &Stored,
    database: &DatabaseName,
    made: &ProvisionedRole,
) -> BackendResult<()> {
    let failed = || refused("the new tenant role cannot log in to its database (pg_hba.conf, TLS)");
    let tenant = Tenant {
        id: TenantId::new(row.id.as_str()).map_err(|_| failed())?,
        status: TenantStatus::Active,
        database: TenantDatabase::new(
            row.host.clone().ok_or_else(failed)?,
            database.clone(),
            made.role.as_str(),
            made.password.clone(),
        ),
    };
    let config = settings
        .tenants
        .connection_config(&tenant, 1)
        .map_err(|_| failed())?;
    match try_login(config).await {
        Ok(Login::Works) => Ok(()),
        _ => Err(failed()),
    }
}

/// Stores the login and ends the provisioning state.
async fn record(
    settings: &PostgresAdminSettings,
    id: &TenantId,
    database: &DatabaseName,
    made: &ProvisionedRole,
    conn: &laravel::db::Connection,
    inside: &laravel::db::Connection,
    lock: &mut Lock,
) -> BackendResult<()> {
    let name = &settings.central_connection;
    let saved = rows::finish(name, id.as_str(), made.role.as_str(), &made.password).await;
    match saved {
        Ok(()) => Ok(()),
        Err(cause) => undo_unfinished(settings, id, database, conn, inside, lock, cause).await,
    }
}

/// After a failed step the row is read again and held locked while this create's role is removed,
/// so no other run can finish the tenant in between. A finished tenant keeps its role and is a
/// success. When the row cannot be read, or the outer lock is lost, the role is kept: it may be
/// the login of a finished tenant or of a newer run.
async fn undo_unfinished(
    settings: &PostgresAdminSettings,
    id: &TenantId,
    database: &DatabaseName,
    conn: &laravel::db::Connection,
    inside: &laravel::db::Connection,
    lock: &mut Lock,
    cause: BackendError,
) -> BackendResult<()> {
    let kept = || {
        BackendError::new(format!(
            "{cause}; the tenant row or its lock cannot be relied on, so the role of `{}` was kept",
            database.as_str()
        ))
    };
    let central = connection(&settings.central_connection).map_err(|_| kept())?;
    let out = central
        .transaction(async |_| {
            server::keep_idle(&central).await?;
            Ok(match rows::locked(&central, id).await {
                Ok(Some(row)) if !row.provisioning => Ok(()),
                Ok(Some(_)) if !lock.held().await => Err(kept()),
                Ok(Some(_)) => Err(match mark::claim(&central, id.as_str()).await {
                    Ok(claim) => {
                        let roles = &settings.roles;
                        match roles::remove_marked(conn, Some(inside), database, claim, roles).await
                        {
                            Ok(()) => cause.clone(),
                            Err(left) => BackendError::new(format!("{cause}; {left}")),
                        }
                    }
                    Err(_) => kept(),
                }),
                Ok(None) | Err(_) => Err(kept()),
            })
        })
        .await
        .map_err(failed("reading the tenant after a failed step"));
    match out {
        Ok(out) => out,
        Err(_) => Err(kept()),
    }
}
