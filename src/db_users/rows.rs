//! The columns of the central `tenants` table this command reads and writes. Portable SQL, so the
//! central database may be any engine the framework speaks.

use laravel::db::{self, Connection, Driver, Transaction};

use super::{AccountTarget, failed};
use crate::backend::{BackendError, BackendResult};
use crate::pool::ConnectionEngine;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantId};

/// One dedicated, finished tenant. No `Debug`: it holds the stored password.
pub(super) struct Row {
    pub(super) target: AccountTarget,
    pub(super) username: Option<String>,
    pub(super) password: Option<Secret>,
}

const MISSING: &str = "no such tenant, or it is still being created";

fn decode(row: &db::Row, id: &TenantId) -> laravel::Result<Row> {
    let mode: Option<String> = row.try_get("database_mode")?;
    if mode.as_deref() != Some("dedicated") {
        return Err(laravel::Error::msg(
            "the tenant has no database of its own (database mode is not `dedicated`)",
        ));
    }
    let database: Option<String> = row.try_get("database")?;
    let database = database
        .and_then(|name| DatabaseName::new(name).ok())
        .ok_or_else(|| laravel::Error::msg("the stored database name is missing or invalid"))?;
    let engine: Option<String> = row.try_get("db_engine")?;
    let engine = engine
        .as_deref()
        .map(str::parse::<ConnectionEngine>)
        .transpose()
        .map_err(|_| laravel::Error::msg("the stored database engine is unknown"))?;
    let password: Option<String> = row.try_get("db_password")?;
    Ok(Row {
        target: AccountTarget {
            id: id.clone(),
            database,
            engine,
            host: row.try_get("db_host")?,
            port: row.try_get("db_port")?,
            user_host: row.try_get("db_user_host")?,
        },
        username: row.try_get("db_username")?,
        password: password.map(Secret::new),
    })
}

pub(super) async fn ids(central: &Connection) -> BackendResult<Vec<String>> {
    let rows = db::query!(central, "SELECT id FROM tenants ORDER BY id")
        .select()
        .await
        .map_err(|e| failed("listing tenants failed", e))?;
    rows.iter()
        .map(|row| row.try_get("id"))
        .collect::<laravel::Result<Vec<String>>>()
        .map_err(|e| failed("listing tenants failed", e))
}

pub(super) async fn read(central: &Connection, id: &TenantId) -> BackendResult<Row> {
    let key = id.as_str();
    let row = db::query!(
        central,
        "SELECT * FROM tenants WHERE id = {key} AND NOT provisioning"
    )
    .select_one()
    .await
    .map_err(|e| failed("reading the tenant failed", e))?
    .ok_or_else(|| BackendError::new(MISSING))?;
    decode(&row, id).map_err(|e| failed("reading the tenant failed", e))
}

/// [`read`] inside the transaction, keeping the row locked until it ends. SQLite has no row locks.
pub(super) async fn lock(tx: &mut Transaction<'_>, id: &TenantId) -> laravel::Result<Row> {
    let key = id.as_str();
    let row = if tx.driver() == Driver::Sqlite {
        db::query!(
            tx,
            "SELECT * FROM tenants WHERE id = {key} AND NOT provisioning"
        )
        .select_one()
        .await?
    } else {
        db::query!(
            tx,
            "SELECT * FROM tenants WHERE id = {key} AND NOT provisioning FOR UPDATE"
        )
        .select_one()
        .await?
    };
    let row = row.ok_or_else(|| laravel::Error::msg(MISSING))?;
    decode(&row, id)
}

/// Refuses when another tenant logs in with one of this tenant's two account names.
pub(super) async fn refuse_shared_names(
    tx: &mut Transaction<'_>,
    id: &TenantId,
    names: &[String; 2],
) -> laravel::Result<()> {
    let key = id.as_str();
    let (first, second) = (names[0].as_str(), names[1].as_str());
    let other = db::query!(
        tx,
        "SELECT id FROM tenants WHERE id <> {key} AND db_username IN ({first}, {second})"
    )
    .select_one()
    .await?;
    match other {
        None => Ok(()),
        Some(_) => Err(laravel::Error::msg(
            "refusing: another tenant logs in with one of this tenant's account names",
        )),
    }
}

/// Points the tenant at `user`. The password is a bound value, never SQL text.
pub(super) async fn store(
    tx: &mut Transaction<'_>,
    id: &TenantId,
    user: &str,
    password: &Secret,
    user_host: Option<String>,
) -> laravel::Result<()> {
    let key = id.as_str();
    let password = password.expose();
    db::query!(
        tx,
        "UPDATE tenants SET db_username = {user}, db_password = {password}, \
         db_user_host = {user_host}, updated_at = CURRENT_TIMESTAMP WHERE id = {key}"
    )
    .update()
    .await
    .map(|_| ())
}
