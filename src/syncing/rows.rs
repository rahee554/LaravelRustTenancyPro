//! The SQL of a sync, for the four engines, and typed reads of the values.
//!
//! Table and column names come only from a checked [`SyncResource`]; every value is bound.

use laravel::db::{Driver, Row, Value};
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use laravel::time::civil::{Date, DateTime};

use super::resource::{Column, ColumnType, SyncResource};

/// The rows the sync inserted into this tenant.
pub(super) const LEDGER: &str = "tenancy_sync_rows";
/// One row per resource, updated first in every run to make runs wait for each other.
pub(super) const LOCKS: &str = "tenancy_sync_locks";

pub(super) fn create_ledger(driver: Driver) -> String {
    // Keys that differ only in case are different rows.
    let exact = if matches!(driver, Driver::MySql | Driver::MariaDb) {
        " CHARACTER SET utf8mb4 COLLATE utf8mb4_bin"
    } else {
        ""
    };
    format!(
        "CREATE TABLE IF NOT EXISTS {LEDGER} (resource VARCHAR(64) NOT NULL, \
         row_key VARCHAR(191){exact} NOT NULL, PRIMARY KEY (resource, row_key))"
    )
}

pub(super) fn create_locks() -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {LOCKS} \
         (resource VARCHAR(64) NOT NULL PRIMARY KEY, runs BIGINT NOT NULL)"
    )
}

fn quote(driver: Driver, name: &str) -> String {
    match driver {
        Driver::MySql | Driver::MariaDb => format!("`{name}`"),
        _ => format!("\"{name}\""),
    }
}

/// The `n`th placeholder, from 1.
pub(super) fn mark(driver: Driver, n: usize) -> String {
    match driver {
        Driver::Postgres => format!("${n}"),
        _ => "?".to_owned(),
    }
}

fn list<'a>(driver: Driver, columns: impl Iterator<Item = &'a Column>) -> String {
    let names: Vec<String> = columns.map(|c| quote(driver, &c.name)).collect();
    names.join(", ")
}

/// The chosen central rows and the values to bind. At most one row more than the limit, so that a
/// cut list is noticed.
pub(super) fn select_central(
    driver: Driver,
    resource: &SyncResource,
    tenant: &str,
) -> (String, Vec<Value<'static>>) {
    let mut sql = format!(
        "SELECT {} FROM {}",
        list(driver, resource.all_columns()),
        quote(driver, &resource.central_table)
    );
    let mine = resource
        .tenant_column
        .as_ref()
        .map(|column| -> (_, Value<'static>) { (column.clone(), tenant.to_owned().into()) });
    let mut values = Vec::new();
    for (column, value) in resource.filters.iter().cloned().chain(mine) {
        let joint = if values.is_empty() { "WHERE" } else { "AND" };
        values.push(value);
        sql.push_str(&format!(
            " {joint} {} = {}",
            quote(driver, &column),
            mark(driver, values.len())
        ));
    }
    let limit = resource.max_rows.saturating_add(1);
    sql.push_str(&format!(" LIMIT {limit}"));
    (sql, values)
}

pub(super) fn select_one(driver: Driver, resource: &SyncResource) -> String {
    format!(
        "SELECT {} FROM {} WHERE {} = {}",
        list(driver, resource.all_columns()),
        quote(driver, &resource.tenant_table),
        quote(driver, &resource.key.name),
        mark(driver, 1)
    )
}

/// Binds the key, then the columns.
pub(super) fn insert(driver: Driver, resource: &SyncResource) -> String {
    let marks: Vec<String> = (1..=resource.columns.len() + 1)
        .map(|n| mark(driver, n))
        .collect();
    format!(
        "INSERT INTO {} ({}) VALUES ({})",
        quote(driver, &resource.tenant_table),
        list(driver, resource.all_columns()),
        marks.join(", ")
    )
}

/// Binds the columns, then the key. Only for a resource that has columns.
pub(super) fn update(driver: Driver, resource: &SyncResource) -> String {
    let sets: Vec<String> = resource
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{} = {}", quote(driver, &c.name), mark(driver, i + 1)))
        .collect();
    format!(
        "UPDATE {} SET {} WHERE {} = {}",
        quote(driver, &resource.tenant_table),
        sets.join(", "),
        quote(driver, &resource.key.name),
        mark(driver, resource.columns.len() + 1)
    )
}

pub(super) fn delete(driver: Driver, resource: &SyncResource) -> String {
    format!(
        "DELETE FROM {} WHERE {} = {}",
        quote(driver, &resource.tenant_table),
        quote(driver, &resource.key.name),
        mark(driver, 1)
    )
}

/// The values of a row, key first.
pub(super) fn values(row: &Row, resource: &SyncResource) -> laravel::Result<Vec<Value<'static>>> {
    resource.all_columns().map(|c| value(row, c)).collect()
}

pub(super) fn value(row: &Row, column: &Column) -> laravel::Result<Value<'static>> {
    let name = column.name.as_str();
    Ok(match column.kind {
        ColumnType::Text => row.try_get::<Option<String>>(name)?.into(),
        ColumnType::Integer => row.try_get::<Option<i64>>(name)?.into(),
        ColumnType::Float => row.try_get::<Option<f64>>(name)?.into(),
        ColumnType::Boolean => row.try_get::<Option<bool>>(name)?.into(),
        ColumnType::Decimal => row.try_get::<Option<Decimal>>(name)?.into(),
        ColumnType::Bytes => row.try_get::<Option<Vec<u8>>>(name)?.into(),
        ColumnType::Date => row.try_get::<Option<Date>>(name)?.into(),
        ColumnType::DateTime => row.try_get::<Option<DateTime>>(name)?.into(),
        ColumnType::Timestamp => row.try_get::<Option<Timestamp>>(name)?.into(),
        ColumnType::Uuid => row.try_get::<Option<Uuid>>(name)?.into(),
    })
}

/// A key as the ledger stores it. `None` for NULL and for a text too long to record.
pub(super) fn key_text(value: &Value<'_>) -> Option<String> {
    let text = match value {
        Value::Text(Some(text)) => text.to_string(),
        Value::BigInteger(Some(number)) => number.to_string(),
        Value::Uuid(Some(uuid)) => uuid.to_string(),
        _ => return None,
    };
    (text.chars().count() <= 191).then_some(text)
}

/// The key a recorded text stands for. `None` when the resource's key type has changed.
pub(super) fn key_value(kind: ColumnType, text: &str) -> Option<Value<'static>> {
    match kind {
        ColumnType::Text => Some(text.to_owned().into()),
        ColumnType::Integer => text.parse().ok().map(|n: i64| n.into()),
        ColumnType::Uuid => text.parse().ok().map(|id: Uuid| id.into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resource() -> SyncResource {
        SyncResource::new("plans", "plans", "code", ColumnType::Text)
            .column("name", ColumnType::Text)
            .only_where("published", true)
            .per_tenant("team")
            .max_rows(5)
    }

    #[test]
    fn statements_name_only_registered_columns_on_every_engine() {
        let resource = resource();
        let (sql, values) = select_central(Driver::Postgres, &resource, "a");
        assert_eq!(
            sql,
            "SELECT \"code\", \"name\" FROM \"plans\" WHERE \"published\" = $1 \
             AND \"team\" = $2 LIMIT 6"
        );
        assert_eq!(values.len(), 2);
        for driver in [Driver::MySql, Driver::MariaDb] {
            assert_eq!(
                update(driver, &resource),
                "UPDATE `plans` SET `name` = ? WHERE `code` = ?"
            );
            assert!(create_ledger(driver).contains("utf8mb4_bin"));
        }
        assert_eq!(
            insert(Driver::Sqlite, &resource),
            "INSERT INTO \"plans\" (\"code\", \"name\") VALUES (?, ?)"
        );
    }
}
