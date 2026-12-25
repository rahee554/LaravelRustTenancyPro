//! The sync's own two tables in the tenant database: which rows it inserted, and the lock row.

use std::collections::BTreeSet;

use laravel::db::{self, AssertSqlSafe, Connection, Driver, Transaction};

use super::apply::{LEDGER_FAILED, Refused, step};
use super::resource::SyncResource;
use super::rows::{LEDGER, LOCKS, create_ledger, create_locks, mark};

/// The ledger tables and this resource's lock row, outside the transaction: MySQL commits a
/// transaction on `CREATE TABLE`.
pub(super) async fn prepare(
    resource: &SyncResource,
    target: &Connection,
    driver: Driver,
) -> laravel::Result<()> {
    for sql in [create_ledger(driver), create_locks()] {
        target.query(AssertSqlSafe(sql)).statement().await?;
    }
    let sql = format!(
        "INSERT INTO {LOCKS} (resource, runs) VALUES ({}, 0)",
        mark(driver, 1)
    );
    match target
        .query(AssertSqlSafe(sql))
        .bind(resource.name.clone())
        .insert()
        .await
    {
        Err(error) if !db::is_unique_violation(&error) => Err(error),
        _ => Ok(()),
    }
}

/// The keys of the rows the sync inserted for this resource.
pub(super) async fn recorded(
    tx: &mut Transaction<'_>,
    resource: &SyncResource,
    driver: Driver,
) -> laravel::Result<BTreeSet<String>> {
    let sql = format!(
        "SELECT row_key FROM {LEDGER} WHERE resource = {}",
        mark(driver, 1)
    );
    let found = tx
        .query(AssertSqlSafe(sql))
        .bind(resource.name.clone())
        .select()
        .await?;
    found
        .iter()
        .map(|row| row.try_get::<String>("row_key"))
        .collect()
}

/// Records `key` as inserted by the sync. It may be recorded already: the tenant deleted the row
/// and the sync restores it.
pub(super) async fn record(
    tx: &mut Transaction<'_>,
    resource: &SyncResource,
    driver: Driver,
    key: &str,
) -> Result<(), Refused> {
    forget(tx, resource, driver, key).await?;
    let sql = format!(
        "INSERT INTO {LEDGER} (resource, row_key) VALUES ({}, {})",
        mark(driver, 1),
        mark(driver, 2)
    );
    tx.query(AssertSqlSafe(sql))
        .bind(resource.name.clone())
        .bind(key.to_owned())
        .insert()
        .await
        .map_err(step(LEDGER_FAILED))?;
    Ok(())
}

pub(super) async fn forget(
    tx: &mut Transaction<'_>,
    resource: &SyncResource,
    driver: Driver,
    key: &str,
) -> Result<(), Refused> {
    let sql = format!(
        "DELETE FROM {LEDGER} WHERE resource = {} AND row_key = {}",
        mark(driver, 1),
        mark(driver, 2)
    );
    tx.query(AssertSqlSafe(sql))
        .bind(resource.name.clone())
        .bind(key.to_owned())
        .delete()
        .await
        .map_err(step(LEDGER_FAILED))?;
    Ok(())
}
