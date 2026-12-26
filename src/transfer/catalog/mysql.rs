//! The catalog of a MySQL or MariaDB database.

use laravel::db::Transaction;

use super::{Catalog, Table, attach_keys, is_own};
use crate::pool::ConnectionEngine;
use crate::transfer::family::{Column, Family, Length};

const TABLES: &str = "SELECT CAST(TABLE_NAME AS CHAR) AS n, CAST(TABLE_TYPE AS CHAR) AS k, \
     CAST(COALESCE(ENGINE, '') AS CHAR) AS e FROM information_schema.TABLES \
     WHERE TABLE_SCHEMA = DATABASE() ORDER BY TABLE_NAME";
const COLUMNS: &str = "SELECT CAST(COLUMN_NAME AS CHAR) AS n, CAST(DATA_TYPE AS CHAR) AS t, \
     CAST(COLUMN_TYPE AS CHAR) AS f, \
     CAST(COALESCE(CHARACTER_MAXIMUM_LENGTH, -1) AS SIGNED) AS l, \
     CAST(COALESCE(NUMERIC_PRECISION, -1) AS SIGNED) AS p, \
     CAST(COALESCE(NUMERIC_SCALE, 0) AS SIGNED) AS s, \
     CAST(COALESCE(DATETIME_PRECISION, 0) AS SIGNED) AS d, \
     CAST(IS_NULLABLE = 'YES' AS SIGNED) AS o, CAST(EXTRA AS CHAR) AS x \
     FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ? \
     ORDER BY ORDINAL_POSITION";
const KEYS: &str = "SELECT CAST(TABLE_NAME AS CHAR) AS a, CAST(CONSTRAINT_NAME AS CHAR) AS b, \
     CAST(COLUMN_NAME AS CHAR) AS c, CAST(REFERENCED_TABLE_NAME AS CHAR) AS d, \
     CAST(REFERENCED_COLUMN_NAME AS CHAR) AS e FROM information_schema.KEY_COLUMN_USAGE \
     WHERE TABLE_SCHEMA = DATABASE() AND REFERENCED_TABLE_NAME IS NOT NULL \
     ORDER BY TABLE_NAME, CONSTRAINT_NAME, ORDINAL_POSITION";
const TRIGGERS: &str = "SELECT CAST(EVENT_OBJECT_TABLE AS CHAR) AS t, \
     CAST(TRIGGER_NAME AS CHAR) AS n FROM information_schema.TRIGGERS \
     WHERE TRIGGER_SCHEMA = DATABASE()";
const ROUTINES: &str = "SELECT COUNT(*) FROM information_schema.ROUTINES \
     WHERE ROUTINE_SCHEMA = DATABASE()";

type Described = (String, String, String, i64, i64, i64, i64, i64, String);

pub(super) async fn read(
    tx: &mut Transaction<'static>,
    engine: ConnectionEngine,
) -> laravel::Result<Catalog> {
    let mut catalog = Catalog::new(engine);
    let found: Vec<(String, String, String)> = tx.query(TABLES).select_as().await?;
    for (name, kind, storage) in found {
        if is_own(&name) {
            continue;
        }
        if kind.contains("VIEW") {
            catalog.notes.push(format!("view {name:?} is not copied"));
            continue;
        }
        if kind != "BASE TABLE" {
            catalog.problem(&name, format!("it is a {}", kind.to_ascii_lowercase()));
            continue;
        }
        // Another engine has no consistent read and no row locks.
        if !storage.eq_ignore_ascii_case("InnoDB") {
            catalog.problem(
                &name,
                format!("its storage engine is {storage}, not InnoDB"),
            );
            continue;
        }
        let rows: Vec<Described> = tx.query(COLUMNS).bind(name.as_str()).select_as().await?;
        let mut columns = Vec::new();
        let mut counter = None;
        for row in rows {
            let extra = row.8.to_ascii_lowercase();
            let Some(family) = family(&row) else {
                catalog.problem(
                    &name,
                    format!("column {:?} has the type {:?}", row.0, row.1),
                );
                continue;
            };
            if extra.contains("auto_increment") {
                counter = Some(row.0.clone());
            }
            columns.push(Column {
                family,
                nullable: row.7 != 0,
                generated: is_generated(&extra),
                name: row.0,
            });
        }
        catalog.tables.push(Table {
            name,
            columns,
            counter,
            identity: false,
            foreign_keys: Vec::new(),
        });
    }
    let keys = tx.query(KEYS).select_as().await?;
    attach_keys(&mut catalog, keys);
    let triggers: Vec<(String, String)> = tx.query(TRIGGERS).select_as().await?;
    for (table, trigger) in triggers {
        catalog.problem(&table, format!("it has the trigger {trigger:?}"));
    }
    let routines = tx.query(ROUTINES).scalar::<i64>().await?.unwrap_or(0);
    if routines > 0 {
        catalog
            .notes
            .push(format!("{routines} stored routines are not copied"));
    }
    Ok(catalog)
}

/// `DEFAULT_GENERATED` is an expression default, which is an ordinary column.
fn is_generated(extra: &str) -> bool {
    extra.contains("virtual generated")
        || extra.contains("stored generated")
        || extra.contains("persistent generated")
        || extra == "virtual"
        || extra == "persistent"
}

fn family(row: &Described) -> Option<Family> {
    let (_, kind, full, length, precision, scale, digits, _, _) = row;
    let unsigned = full.contains("unsigned");
    let integer = |bytes| Some(Family::Integer { bytes, unsigned });
    let small = |value: i64| u32::try_from(value).ok();
    let digits = u8::try_from(*digits).ok()?;
    let length = u64::try_from(*length).ok();
    match kind.as_str() {
        "tinyint" => integer(1),
        "smallint" => integer(2),
        "mediumint" => integer(3),
        "int" => integer(4),
        "bigint" => integer(8),
        "year" => Some(Family::Integer {
            bytes: 2,
            unsigned: true,
        }),
        "decimal" => Some(Family::Decimal {
            limit: Some((small(*precision)?, small(*scale)?)),
        }),
        "float" => Some(Family::Float { bytes: 4 }),
        "double" => Some(Family::Float { bytes: 8 }),
        "date" => Some(Family::Date),
        "time" => Some(Family::Time { digits }),
        "datetime" => Some(Family::DateTime { digits }),
        "timestamp" => Some(Family::Timestamp { digits }),
        "json" => Some(Family::Json),
        "varchar" => Some(Family::Text {
            max: Some(Length::Chars(length?)),
        }),
        "tinytext" | "text" | "mediumtext" | "longtext" => Some(Family::Text {
            max: Some(Length::Bytes(match kind.as_str() {
                "tinytext" => 255,
                "text" => 65_535,
                "mediumtext" => 16_777_215,
                _ => 4_294_967_295,
            })),
        }),
        "char" => Some(Family::Char { chars: length? }),
        "binary" => Some(Family::Binary {
            max: Some(length?),
            fixed: true,
        }),
        "varbinary" => Some(Family::Binary {
            max: Some(length?),
            fixed: false,
        }),
        "tinyblob" | "blob" | "mediumblob" | "longblob" => Some(Family::Binary {
            max: Some(match kind.as_str() {
                "tinyblob" => 255,
                "blob" => 65_535,
                "mediumblob" => 16_777_215,
                _ => 4_294_967_295,
            }),
            fixed: false,
        }),
        "enum" => Some(Family::Enum),
        "uuid" => Some(Family::Uuid),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(kind: &str, full: &str) -> Option<Family> {
        family(&(
            "c".into(),
            kind.into(),
            full.into(),
            10,
            10,
            2,
            6,
            1,
            String::new(),
        ))
    }

    #[test]
    fn types_have_their_families_and_the_rest_have_none() {
        let big = Family::Integer {
            bytes: 8,
            unsigned: true,
        };
        assert_eq!(of("bigint", "bigint(20) unsigned"), Some(big));
        assert_eq!(
            of("decimal", "decimal(10,2)"),
            Some(Family::Decimal {
                limit: Some((10, 2))
            })
        );
        for kind in ["bit", "set", "geometry", "point", "vector", "inet6"] {
            assert_eq!(of(kind, kind), None, "{kind}");
        }
    }

    #[test]
    fn an_expression_default_is_not_a_generated_column() {
        assert!(!is_generated(
            "default_generated on update current_timestamp"
        ));
        assert!(is_generated("stored generated") && is_generated("virtual generated"));
    }
}
