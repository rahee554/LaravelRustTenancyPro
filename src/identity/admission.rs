//! What must hold before a tenant's connection is used: the server is the trusted one, and the
//! database is the tenant's. Requests, jobs, seeders and commands all ask here.
//!
//! 1. [`server`], for every use: the pin of a tenant on a registered server, or a refusal when that
//!    server is not trusted any more. No query for a tenant on any other server.
//! 2. The caller builds the configuration and gets its pool, which must have the same pin.
//! 3. [`pool`], once for each registration of a pool; or [`private`] for a connection of its own.

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection};

use super::{IdentityError, MarkAction, MarkState, Refusal, check_mark, required};
use crate::backend::{BackendError, BackendResult};
use crate::pool::PoolLease;
use crate::servers::{Pin, ServerError, pins};
use crate::tenant::{Tenant, TenantDatabase, TenantId};

fn refused_server(tenant: &TenantId, error: &ServerError) -> Refusal {
    tracing::error!(
        target: "tenancy_pro::identity", tenant = tenant.as_str(), %error,
        "the tenant's database server is refused"
    );
    match error {
        ServerError::Store | ServerError::Unreachable(_) => Refusal::Unavailable,
        _ => Refusal::Refused,
    }
}

/// Call before the connection of `tenant` is configured, for every use, also of an open pool.
pub(crate) async fn server(tenant: &Tenant) -> Result<Option<Pin>, Refusal> {
    pins::current(&tenant.database)
        .await
        .map_err(|error| refused_server(&tenant.id, &error))
}

async fn connection_is_the_tenants(
    connection: &Connection,
    tenant: &TenantId,
    pin: Option<&Pin>,
) -> Result<(), Refusal> {
    if let Some(pin) = pin {
        pin.confirm(connection)
            .await
            .map_err(|error| refused_server(tenant, &error))?;
    }
    if !required() {
        return Ok(());
    }
    check_mark(connection, tenant).await.map_err(|error| {
        // `check_mark` has logged why the database did not answer.
        if error == IdentityError::Unavailable {
            return Refusal::Unavailable;
        }
        tracing::error!(
            target: "tenancy_pro::identity", tenant = tenant.as_str(), %error,
            "the tenant's database is refused"
        );
        Refusal::Refused
    })
}

/// Checks the pool of `lease` before its first use.
pub(crate) async fn pool(lease: &PoolLease, pin: Option<&Pin>) -> Result<(), Refusal> {
    if pin.is_none() && !required() {
        return Ok(());
    }
    lease
        .check()
        .once(async || {
            let connection =
                db::connection(lease.connection_name()).map_err(|_| Refusal::Unavailable)?;
            connection_is_the_tenants(&connection, lease.tenant(), pin).await
        })
        .await
}

/// [`act`](super::mark::act) over a connection of its own, for a backend. Nothing is refused here
/// but a server that is not trusted.
pub(crate) async fn mark_over(
    config: ConnectionConfig,
    id: &TenantId,
    database: &TenantDatabase,
    action: MarkAction,
) -> BackendResult<MarkState> {
    #[cfg(feature = "sqlite")]
    if let (laravel::config::database::Source::Sqlite(options), MarkAction::Read) =
        (&config.source, action)
    {
        use crate::sqlite::mark::Index;
        return in_file(options.filename.clone(), id, Index::Renew).await;
    }
    let pin = pins::current(database)
        .await
        .map_err(|error| words(refused_server(id, &error)))?;
    let connection = db::manager()
        .connect(config.max_connections(1))
        .map_err(|_| words(Refusal::Unavailable))?;
    let done = async {
        if let Some(pin) = &pin {
            pin.confirm(&connection)
                .await
                .map_err(|error| words(refused_server(id, &error)))?;
        }
        super::act(&connection, id, action)
            .await
            .map_err(|error| BackendError::new(error.to_string()))
    }
    .await;
    connection.close().await;
    done
}

/// The mark in the SQLite file `path`, read without a connection that would change the tenant's files.
#[cfg(feature = "sqlite")]
pub(crate) async fn in_file(
    path: std::path::PathBuf,
    id: &TenantId,
    index: crate::sqlite::mark::Index,
) -> BackendResult<MarkState> {
    let tenant = id.clone();
    let read = move || crate::sqlite::mark::read(&path, &tenant, index);
    let found = laravel::task::spawn_blocking(read).await;
    found
        .unwrap_or(Err(IdentityError::Unavailable))
        .map_err(|error| {
            tracing::error!(
                target: "tenancy_pro::identity", tenant = id.as_str(),
                "the tenant's database mark cannot be read: the file is locked or cannot be opened"
            );
            BackendError::new(error.to_string())
        })
}

/// Marks the database of a tenant that is being created, before its migrations run.
pub(crate) fn created(state: &MarkState) -> BackendResult<()> {
    match state {
        MarkState::Other(_) => Err(refusing(&IdentityError::OtherTenant)),
        MarkState::Unfinished => Err(refusing(&IdentityError::Unfinished)),
        _ => Ok(()),
    }
}

/// For a command that replaces or removes the data: another tenant's mark, or a restore that did not
/// finish, refuses it always; no mark, or a file that cannot be read, only while [`required`].
pub(crate) fn allowed(state: &MarkState) -> BackendResult<()> {
    match state {
        MarkState::Missing if required() => Err(refusing(&IdentityError::Missing)),
        MarkState::NoDatabase if required() => Err(refusing(&IdentityError::Unavailable)),
        _ => created(state),
    }
}

fn refusing(why: &IdentityError) -> BackendError {
    BackendError::new(format!("refusing: {why}"))
}

fn words(refusal: Refusal) -> BackendError {
    BackendError::new(match refusal {
        Refusal::Refused => {
            "refusing: the tenant's database is not marked as this tenant's (see `tenant:mark`), or \
             its server is not trusted; the log says which"
        }
        Refusal::Unavailable => {
            "the tenant's database or its server cannot be checked now; the log says why"
        }
    })
}

/// Checks a connection a command opened for `tenant` itself, before its first statement.
pub(crate) async fn private(connection: &Connection, tenant: &Tenant) -> BackendResult<()> {
    let pin = server(tenant).await.map_err(words)?;
    connection_is_the_tenants(connection, &tenant.id, pin.as_ref())
        .await
        .map_err(words)
}

/// [`private`] for a configuration that is handed on: asks over a connection of its own.
pub(crate) async fn config(
    config: &ConnectionConfig,
    id: &TenantId,
    database: &TenantDatabase,
) -> BackendResult<()> {
    let pin = pins::current(database)
        .await
        .map_err(|error| words(refused_server(id, &error)))?;
    if pin.is_none() && !required() {
        return Ok(());
    }
    let connection = db::manager()
        .connect(config.clone().max_connections(1))
        .map_err(|_| words(Refusal::Unavailable))?;
    let checked = connection_is_the_tenants(&connection, id, pin.as_ref()).await;
    connection.close().await;
    checked.map_err(words)
}
