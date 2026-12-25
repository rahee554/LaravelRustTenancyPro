//! The columns of a PostgreSQL tenant's `tenants` row. Shared statements are in
//! `ops/admin/rows.rs`.

use laravel::db::{self, Connection, Values, col};

use crate::backend::{BackendError, BackendResult};
use crate::ops::admin::NewTenant;
use crate::ops::admin::rows::{connection, failed};
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantId};

/// A stored row, without its credentials.
#[derive(Debug, Clone)]
pub(super) struct Stored {
    pub(super) id: String,
    pub(super) database: Option<String>,
    pub(super) status: String,
    pub(super) provisioning: bool,
    pub(super) mode: Option<String>,
    pub(super) host: Option<String>,
    pub(super) port: Option<i64>,
}

type Columns = (
    String,
    Option<String>,
    String,
    bool,
    Option<String>,
    Option<String>,
    Option<i64>,
);

const COLUMNS: [&str; 7] = [
    "id",
    "database",
    "status",
    "provisioning",
    "database_mode",
    "db_host",
    "db_port",
];

async fn read(
    conn: &Connection,
    column: &'static str,
    value: &str,
    lock: bool,
) -> BackendResult<Option<Stored>> {
    let query = conn
        .table("tenants")
        .select(COLUMNS)
        .filter(col(column).eq(value))
        .use_write_connection();
    let query = if lock { query.lock_for_update() } else { query };
    let row = query
        .first::<Columns>()
        .await
        .map_err(failed("reading the tenant"))?;
    Ok(row.map(
        |(id, database, status, provisioning, mode, host, port)| Stored {
            id,
            database,
            status,
            provisioning,
            mode,
            host,
            port,
        },
    ))
}

pub(super) async fn by_id(central: &str, id: &TenantId) -> BackendResult<Option<Stored>> {
    read(&connection(central)?, "id", id.as_str(), false).await
}

/// [`by_id`] with the row locked until the surrounding transaction ends.
pub(super) async fn locked(conn: &Connection, id: &TenantId) -> BackendResult<Option<Stored>> {
    read(conn, "id", id.as_str(), true).await
}

pub(super) async fn by_database(
    central: &str,
    database: &DatabaseName,
) -> BackendResult<Option<Stored>> {
    let conn = connection(central)?;
    read(&conn, "database", database.as_str(), false).await
}

/// The stored `db_engine` of the row whose `column` holds `value`; `None` when there is no row.
pub(super) async fn engine_of(
    central: &str,
    column: &'static str,
    value: &str,
) -> BackendResult<Option<Option<String>>> {
    let row = connection(central)?
        .table("tenants")
        .select(["db_engine"])
        .filter(col(column).eq(value))
        .use_write_connection()
        .first::<(Option<String>,)>()
        .await
        .map_err(failed("reading the tenant"))?;
    Ok(row.map(|(engine,)| engine))
}

/// Whether the create of `id` is unfinished, with the password `reserve` wrote; `None` when there
/// is no row.
pub(super) async fn create_state(
    conn: &Connection,
    id: &TenantId,
) -> BackendResult<Option<(bool, Option<Secret>)>> {
    let row = conn
        .table("tenants")
        .select(["provisioning", "db_password"])
        .filter(col("id").eq(id.as_str()))
        .use_write_connection()
        .first::<(bool, Option<String>)>()
        .await
        .map_err(failed("reading the tenant"))?;
    Ok(row.map(|(provisioning, password)| (provisioning, password.map(Secret::new))))
}

/// Inserts the inactive, provisioning row and its domain. `placeholder` is a random password no
/// role has: it keeps the row complete for readers that require a login, until the role is made.
pub(super) async fn reserve(
    central: &str,
    new: &NewTenant,
    host: &str,
    role: &str,
    placeholder: &Secret,
) -> BackendResult<()> {
    let conn = connection(central)?;
    let now = || db::raw!("CURRENT_TIMESTAMP");
    let tenant = Values::new()
        .set("id", new.id.as_str())
        .set("database", new.database.as_str())
        .set("status", "inactive")
        .set("database_mode", "dedicated")
        .set("db_engine", "pgsql")
        .set("db_host", host)
        .set("db_username", role)
        .set("db_password", placeholder.expose())
        .set("provisioning", true)
        .set("created_at", now())
        .set("updated_at", now());
    let domain = Values::new()
        .set("domain", new.domain.as_str())
        .set("tenant_id", new.id.as_str())
        .set("created_at", now())
        .set("updated_at", now());
    conn.transaction(async |_| {
        conn.table("tenants").insert(tenant).await?;
        conn.table("domains").insert(domain).await?;
        Ok(())
    })
    .await
    .map_err(|error| {
        BackendError::new(if db::is_unique_violation(&error) {
            "the tenant id, domain or database already exists"
        } else {
            "registering the tenant failed"
        })
    })
}

/// Stores the role's login and ends the provisioning state, in one statement.
pub(super) async fn finish(
    central: &str,
    id: &str,
    role: &str,
    password: &Secret,
) -> BackendResult<()> {
    let values = Values::new()
        .set("db_username", role)
        .set("db_password", password.expose())
        .set("provisioning", false)
        .set("updated_at", db::raw!("CURRENT_TIMESTAMP"));
    let changed = connection(central)?
        .table("tenants")
        .filter(col("id").eq(id))
        .filter(col("provisioning").eq(true))
        .update(values)
        .await
        .map_err(failed("finishing the tenant"))?;
    if changed == 1 {
        Ok(())
    } else {
        Err(BackendError::new("finishing the tenant failed"))
    }
}
