//! Reading and writing the mark.

use laravel::db::{AssertSqlSafe, Connection, DatabaseError, Driver, Values, col};

use super::restoring::{COLUMNS, MARKED, UNFINISHED};
use super::{IdentityError, MARK_TABLE, MarkAction, MarkState, state_of};
use crate::tenant::TenantId;

#[cfg(feature = "postgres")]
mod kept;

/// Whether `error` is the server's answer that the table is not there. Any other error is not taken
/// for a database without a mark.
fn is_missing_table(error: &laravel::Error, driver: Driver) -> bool {
    let Some(server) = error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error)
    else {
        return false;
    };
    match driver {
        Driver::MySql | Driver::MariaDb => server.mysql_errno == Some(1146),
        Driver::Postgres => server.code.as_deref() == Some("42P01"),
        Driver::Sqlite => server.message.starts_with("no such table"),
    }
}

/// What `connection`'s database says about `tenant`. One small query; writes nothing.
///
/// # Errors
///
/// [`IdentityError::Unavailable`] when the database does not answer. The cause is logged.
pub async fn read_mark(
    connection: &Connection,
    tenant: &TenantId,
) -> Result<MarkState, IdentityError> {
    let found = connection
        .table(MARK_TABLE)
        .filter(col("id").is_in([MARKED, UNFINISHED]))
        .order_by(col("id").asc())
        .select(["id", "tenant_id"])
        .use_write_connection()
        .first::<(i64, String)>()
        .await;
    let state = match found {
        Ok(row) => state_of(row, tenant),
        Err(error) if is_missing_table(&error, connection.driver()) => MarkState::Missing,
        Err(error) => return Err(unavailable(tenant, "read", &error)),
    };
    #[cfg(feature = "postgres")]
    if connection.driver() == Driver::Postgres && state != MarkState::Own {
        return kept::over(connection, tenant, state).await;
    }
    Ok(state)
}

fn unavailable(tenant: &TenantId, what: &str, error: &laravel::Error) -> IdentityError {
    let lost = laravel::db::is_lost_connection(error);
    // The driver's text can hold a host, a user or a path, so only its kind is logged.
    let kind = match error.downcast_ref::<DatabaseError>() {
        Some(DatabaseError::Database(_)) => "the server refused the statement",
        Some(DatabaseError::Tls(_)) => "TLS failed",
        Some(DatabaseError::PoolTimedOut) => "no connection in time",
        _ => "no answer",
    };
    tracing::error!(
        target: "tenancy_pro::identity", tenant = tenant.as_str(), what, kind, lost,
        "the tenant's database mark cannot be used"
    );
    IdentityError::Unavailable
}

/// Refuses unless `connection`'s database is marked for `tenant`, whatever
/// `TENANCY_PRO_DATABASE_IDENTITY` says.
///
/// # Errors
///
/// [`IdentityError`].
pub async fn check_mark(connection: &Connection, tenant: &TenantId) -> Result<(), IdentityError> {
    match read_mark(connection, tenant).await? {
        MarkState::Own => Ok(()),
        MarkState::Missing => Err(IdentityError::Missing),
        MarkState::Unfinished => Err(IdentityError::Unfinished),
        MarkState::NoDatabase => Err(IdentityError::Unavailable),
        MarkState::Other(_) | MarkState::Unsupported => Err(IdentityError::OtherTenant),
    }
}

/// Marks `connection`'s database as `tenant`'s, and reads the mark back. Safe to repeat. A database
/// that has a mark keeps it: one of another tenant is an error, and so is a restore that did not
/// finish. `connection` needs a login that may
/// create a table, and must not be in a transaction (MySQL ends it).
///
/// # Errors
///
/// [`IdentityError::OtherTenant`], [`IdentityError::Unfinished`], or [`IdentityError::Unavailable`].
pub async fn write_mark(connection: &Connection, tenant: &TenantId) -> Result<(), IdentityError> {
    if read_mark(connection, tenant).await? == MarkState::Missing {
        let create = format!("CREATE TABLE IF NOT EXISTS {MARK_TABLE} {COLUMNS}");
        let made = connection.query(AssertSqlSafe(create)).statement().await;
        let row = Values::new()
            .set("id", MARKED)
            .set("tenant_id", tenant.as_str());
        // Two writers at once: one of them fails here, and the row that is there decides below.
        if let Err(error) = connection.table(MARK_TABLE).insert(row).await
            && !laravel::db::is_unique_violation(&error)
        {
            let error = made.err().unwrap_or(error);
            return Err(unavailable(tenant, "write", &error));
        }
    }
    check_mark(connection, tenant).await
}

/// What a backend's [`database_mark`](crate::backend::TenancyBackend::database_mark) does on the
/// tenant's connection.
pub(crate) async fn act(
    connection: &Connection,
    tenant: &TenantId,
    action: MarkAction,
) -> Result<MarkState, IdentityError> {
    let found = read_mark(connection, tenant).await?;
    match (&found, action) {
        (MarkState::Missing, MarkAction::Write) => {
            match write_mark(connection, tenant).await {
                Ok(()) => Ok(MarkState::Own),
                // Someone else was faster.
                Err(IdentityError::OtherTenant) => read_mark(connection, tenant).await,
                Err(error) => Err(error),
            }
        }
        _ => Ok(found),
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
