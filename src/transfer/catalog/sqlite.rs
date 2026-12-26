//! The catalog of a SQLite file. A column's family comes from its declared type: SQLite itself
//! lets any value into any column, so each value is checked when it is read.

use laravel::db::Transaction;

use super::{Catalog, Table, attach_keys, is_own, split_type};
use crate::pool::ConnectionEngine;
use crate::transfer::family::{Column, Family};

const TABLES: &str = "SELECT l.name AS name, l.type AS kind, COALESCE(m.sql, '') AS body \
     FROM pragma_table_list l LEFT JOIN sqlite_master m ON m.name = l.name AND m.type = 'table' \
     WHERE l.schema = 'main' AND l.name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY l.name";
const TRIGGERS: &str = "SELECT tbl_name, name FROM sqlite_master WHERE type = 'trigger'";
const COLUMNS: &str = "SELECT name, type, \"notnull\", hidden, pk FROM pragma_table_xinfo(?) \
     ORDER BY cid";
const KEYS: &str = "SELECT ? AS t, CAST(id AS TEXT), \"from\", \"table\", COALESCE(\"to\", '') \
     FROM pragma_foreign_key_list(?) ORDER BY id, seq";

pub(super) async fn read(tx: &mut Transaction<'static>) -> laravel::Result<Catalog> {
    let mut catalog = Catalog::new(ConnectionEngine::Sqlite);
    let found: Vec<(String, String, String)> = tx.query(TABLES).select_as().await?;
    let mut keys = Vec::new();
    for (name, kind, body) in found {
        match kind.as_str() {
            "table" if is_own(&name) => continue,
            "table" => {}
            "view" => {
                catalog.notes.push(format!("view {name:?} is not copied"));
                continue;
            }
            // The tables behind a virtual one; the virtual one itself is named.
            "shadow" => continue,
            _ => {
                catalog.problem(&name, "it is a virtual table");
                continue;
            }
        }
        let rows: Vec<(String, String, i64, i64, i64)> =
            tx.query(COLUMNS).bind(name.as_str()).select_as().await?;
        let whole_key = rows.iter().filter(|row| row.4 > 0).count() == 1;
        let mut columns = Vec::new();
        let mut counter = None;
        for (column, declared, not_null, hidden, key) in rows {
            let Some(family) = family(&declared) else {
                catalog.problem(
                    &name,
                    format!("column {column:?} has the type {declared:?}"),
                );
                continue;
            };
            if whole_key && key == 1 && declared.eq_ignore_ascii_case("integer") {
                counter = Some(column.clone());
            }
            columns.push(Column {
                name: column,
                family,
                nullable: not_null == 0,
                generated: hidden != 0,
            });
        }
        // Without AUTOINCREMENT the next id is the largest plus one, which needs no counter.
        if !body.to_ascii_lowercase().contains("autoincrement") {
            counter = None;
        }
        keys.extend(
            tx.query(KEYS)
                .bind(name.as_str())
                .bind(name.as_str())
                .select_as::<(String, String, String, String, String)>()
                .await?,
        );
        catalog.tables.push(Table {
            name,
            columns,
            counter,
            identity: false,
            foreign_keys: Vec::new(),
        });
    }
    attach_keys(&mut catalog, keys);
    let triggers: Vec<(String, String)> = tx.query(TRIGGERS).select_as().await?;
    for (table, trigger) in triggers {
        catalog.problem(&table, format!("it has the trigger {trigger:?}"));
    }
    Ok(catalog)
}

/// The family of a declared type: the names the framework's schema builder writes and their usual
/// other spellings. Any other name is not guessed at.
fn family(declared: &str) -> Option<Family> {
    let (name, _) = split_type(declared);
    Some(match name.as_str() {
        "integer" | "int" | "tinyint" | "smallint" | "mediumint" | "bigint" | "int2" | "int8"
        | "integer unsigned" | "bigint unsigned" => Family::Integer {
            bytes: 8,
            unsigned: false,
        },
        "boolean" | "bool" => Family::Boolean,
        "numeric" | "decimal" => Family::Decimal { limit: None },
        "float" | "real" | "double" | "double precision" => Family::Float { bytes: 8 },
        "varchar" | "char" | "character" | "text" | "clob" | "nvarchar" | "nchar" => {
            Family::Text { max: None }
        }
        "date" => Family::Date,
        "datetime" | "timestamp" => Family::DateTime { digits: 9 },
        "time" => Family::Time { digits: 9 },
        "json" | "jsonb" => Family::Json,
        "blob" | "binary" | "varbinary" => Family::Binary {
            max: None,
            fixed: false,
        },
        "uuid" => Family::Uuid,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The types `laravel-rust-database-0.5.0/src/db/schema/compile.rs` writes for SQLite.
    #[test]
    fn every_type_the_schema_builder_writes_has_a_family_and_others_do_not() {
        for declared in [
            "varchar",
            "text",
            "integer",
            "float",
            "double",
            "numeric",
            "tinyint(1)",
            "date",
            "datetime",
            "time",
            "blob",
        ] {
            assert!(family(declared).is_some(), "{declared}");
        }
        for declared in ["", "geometry", "money", "vector(3)"] {
            assert!(family(declared).is_none(), "{declared}");
        }
    }
}
