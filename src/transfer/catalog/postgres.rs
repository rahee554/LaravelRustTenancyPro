//! The catalog of a PostgreSQL database: the tables of the schema unqualified names are made in.

use laravel::db::Transaction;

use super::{Catalog, Table, attach_keys, is_own};
use crate::pool::ConnectionEngine;
use crate::transfer::family::{Column, Family, Length};

const TABLES: &str = "SELECT c.relname::text, c.relkind::text, \
     (c.relispartition OR c.relkind = 'p')::int::bigint, \
     (c.relforcerowsecurity)::int::bigint \
     FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
     WHERE n.nspname = pg_catalog.current_schema() AND c.relkind IN ('r', 'p', 'v', 'm', 'f') \
     ORDER BY c.relname";
const COLUMNS: &str = "SELECT a.attname::text, t.typname::text, t.typtype::text, \
     a.atttypmod::bigint, (NOT a.attnotnull)::int::bigint, (a.attgenerated <> '')::int::bigint, \
     (a.attidentity <> '')::int::bigint, (a.attidentity <> '' OR COALESCE(\
     pg_catalog.pg_get_serial_sequence(pg_catalog.quote_ident(n.nspname) || '.' || \
     pg_catalog.quote_ident(c.relname), a.attname), '') <> '')::int::bigint \
     FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
     JOIN pg_catalog.pg_type t ON t.oid = a.atttypid \
     WHERE n.nspname = pg_catalog.current_schema() AND c.relname = $1::text \
     AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum";
const KEYS: &str = "SELECT c.relname::text, k.conname::text, la.attname::text, r.relname::text, \
     ra.attname::text FROM pg_catalog.pg_constraint k \
     JOIN pg_catalog.pg_class c ON c.oid = k.conrelid \
     JOIN pg_catalog.pg_class r ON r.oid = k.confrelid \
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
     CROSS JOIN LATERAL pg_catalog.unnest(k.conkey) WITH ORDINALITY AS p(num, ord) \
     JOIN pg_catalog.pg_attribute la ON la.attrelid = k.conrelid AND la.attnum = p.num \
     JOIN pg_catalog.pg_attribute ra ON ra.attrelid = k.confrelid \
     AND ra.attnum = k.confkey[p.ord] \
     WHERE k.contype = 'f' AND n.nspname = pg_catalog.current_schema() \
     ORDER BY c.relname, k.conname, p.ord";
const TRIGGERS: &str = "SELECT c.relname::text, t.tgname::text FROM pg_catalog.pg_trigger t \
     JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid \
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
     WHERE NOT t.tgisinternal AND n.nspname = pg_catalog.current_schema()";

type Described = (String, String, String, i64, i64, i64, i64, i64);

pub(super) async fn read(tx: &mut Transaction<'static>) -> laravel::Result<Catalog> {
    let mut catalog = Catalog::new(ConnectionEngine::Postgres);
    let found: Vec<(String, String, i64, i64)> = tx.query(TABLES).select_as().await?;
    for (name, kind, partition, forced) in found {
        if is_own(&name) {
            continue;
        }
        if matches!(kind.as_str(), "v" | "m") {
            catalog.notes.push(format!("view {name:?} is not copied"));
            continue;
        }
        if kind == "f" || partition != 0 {
            let what = if kind == "f" {
                "a foreign table"
            } else {
                "partitioned"
            };
            catalog.problem(&name, format!("it is {what}"));
            continue;
        }
        // Row security could hide rows from the reader.
        if forced != 0 {
            catalog.problem(&name, "it forces row level security");
            continue;
        }
        let rows: Vec<Described> = tx.query(COLUMNS).bind(name.as_str()).select_as().await?;
        let mut columns = Vec::new();
        let (mut counter, mut identity) = (None, false);
        for (column, kind, class, modifier, nullable, generated, is_identity, counts) in rows {
            let Some(family) = family(&kind, &class, modifier) else {
                catalog.problem(&name, format!("column {column:?} has the type {kind:?}"));
                continue;
            };
            identity |= is_identity != 0;
            if counts != 0 {
                counter = Some(column.clone());
            }
            columns.push(Column {
                name: column,
                family,
                nullable: nullable != 0,
                generated: generated != 0,
            });
        }
        catalog.tables.push(Table {
            name,
            columns,
            counter,
            identity,
            foreign_keys: Vec::new(),
        });
    }
    let keys = tx.query(KEYS).select_as().await?;
    attach_keys(&mut catalog, keys);
    let triggers: Vec<(String, String)> = tx.query(TRIGGERS).select_as().await?;
    for (table, trigger) in triggers {
        catalog.problem(&table, format!("it has the trigger {trigger:?}"));
    }
    Ok(catalog)
}

fn family(name: &str, class: &str, modifier: i64) -> Option<Family> {
    if class == "e" {
        return Some(Family::Enum);
    }
    if class != "b" {
        return None;
    }
    let integer = |bytes| Family::Integer {
        bytes,
        unsigned: false,
    };
    // -1 is no limit; a length is stored plus four.
    let length = u64::try_from(modifier - 4).ok();
    let digits = u8::try_from(modifier).unwrap_or(6);
    Some(match name {
        "bool" => Family::Boolean,
        "int2" => integer(2),
        "int4" => integer(4),
        "int8" => integer(8),
        "numeric" => Family::Decimal {
            limit: match modifier {
                -1 => None,
                _ => {
                    let packed = u32::try_from(modifier - 4).ok()?;
                    let scale = packed & 0x7ff;
                    // A negative scale rounds to tens; it has no form elsewhere.
                    if scale > 1000 {
                        return None;
                    }
                    Some(((packed >> 16) & 0xffff, scale))
                }
            },
        },
        "float4" => Family::Float { bytes: 4 },
        "float8" => Family::Float { bytes: 8 },
        "date" => Family::Date,
        "time" => Family::Time { digits },
        "timestamp" => Family::DateTime { digits },
        "timestamptz" => Family::Timestamp { digits },
        "json" | "jsonb" => Family::Json,
        "bytea" => Family::Binary {
            max: None,
            fixed: false,
        },
        "varchar" => Family::Text {
            max: length.map(Length::Chars),
        },
        "text" | "citext" => Family::Text { max: None },
        "bpchar" => match length {
            Some(chars) => Family::Char { chars },
            None => Family::Text { max: None },
        },
        "uuid" => Family::Uuid,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_become_limits_and_unknown_types_have_no_family() {
        let numeric = family("numeric", "b", ((10 << 16) | 2) + 4);
        assert_eq!(
            numeric,
            Some(Family::Decimal {
                limit: Some((10, 2))
            })
        );
        assert_eq!(
            family("numeric", "b", -1),
            Some(Family::Decimal { limit: None })
        );
        assert_eq!(
            family("varchar", "b", 259),
            Some(Family::Text {
                max: Some(Length::Chars(255))
            })
        );
        assert_eq!(family("mood", "e", -1), Some(Family::Enum));
        for (name, class) in [
            ("_int4", "b"),
            ("inet", "b"),
            ("timetz", "b"),
            ("int4range", "r"),
            ("pair", "c"),
            ("email", "d"),
            ("vector", "b"),
        ] {
            assert_eq!(family(name, class, -1), None, "{name}");
        }
    }
}
