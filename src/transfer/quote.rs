//! The SQL text of a copy. Table and column names come from the catalogs and are the only thing
//! spliced in; every value is bound.

use crate::pool::ConnectionEngine;

use super::family::{Column, Family, ValueProblem, is_mysql};

/// The longest name, in bytes. PostgreSQL silently cuts a name after 63.
const MAX_NAME: usize = 64;
const MAX_POSTGRES_NAME: usize = 63;
/// Rows per insert, whatever the engine allows.
const MAX_BATCH_ROWS: usize = 500;

/// Quotes a name by doubling the engine's quote character.
pub(crate) fn quote(engine: ConnectionEngine, name: &str) -> Result<String, ValueProblem> {
    let max = if engine == ConnectionEngine::Postgres {
        MAX_POSTGRES_NAME
    } else {
        MAX_NAME
    };
    if name.is_empty() || name.len() > max || name.contains('\0') {
        return Err(ValueProblem::InvalidName);
    }
    Ok(if is_mysql(engine) {
        format!("`{}`", name.replace('`', "``"))
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    })
}

fn copied(columns: &[Column]) -> Result<Vec<&Column>, ValueProblem> {
    let copied: Vec<&Column> = columns.iter().filter(|c| !c.generated).collect();
    if copied.is_empty() {
        return Err(ValueProblem::UnsupportedColumns);
    }
    Ok(copied)
}

/// The select that reads a table. Columns are aliased `c0`, `c1`, ... in the order of the columns
/// that are not generated; on SQLite each also has `t0`, `t1`, ... holding its `typeof`.
/// `lock` adds the shared row locks of a MySQL or MariaDB conversion.
pub(crate) fn select_sql(
    engine: ConnectionEngine,
    table: &str,
    columns: &[Column],
    lock: bool,
) -> Result<String, ValueProblem> {
    let mut items = Vec::new();
    for (index, column) in copied(columns)?.into_iter().enumerate() {
        let name = quote(engine, &column.name)?;
        // Read as text what the framework's decoders would round or refuse.
        let as_text = matches!(
            column.family,
            Family::Decimal { .. }
                | Family::Date
                | Family::Time { .. }
                | Family::DateTime { .. }
                | Family::Timestamp { .. }
                | Family::Json
                | Family::Uuid
                | Family::Enum
        );
        if engine == ConnectionEngine::Sqlite {
            items.push(format!("typeof({name}) AS t{index}"));
            items.push(format!(
                "CASE typeof({name}) WHEN 'text' THEN CAST({name} AS BLOB) ELSE {name} END AS c{index}"
            ));
        } else if engine == ConnectionEngine::Postgres
            // `citext` and enum types are reported as text.
            && (as_text || matches!(column.family, Family::Text { .. } | Family::Char { .. }))
        {
            items.push(format!("{name}::text AS c{index}"));
        } else if is_mysql(engine) && as_text {
            items.push(format!("CAST({name} AS CHAR) AS c{index}"));
        } else {
            items.push(format!("{name} AS c{index}"));
        }
    }
    let locking = if lock && is_mysql(engine) {
        " LOCK IN SHARE MODE"
    } else {
        ""
    };
    Ok(format!(
        "SELECT {} FROM {}{locking}",
        items.join(", "),
        quote(engine, table)?
    ))
}

/// The most rows one insert of `columns` values takes: 500, or what the engine's parameter limit
/// allows. The writer also stops at 1 MiB.
pub(crate) fn batch_rows(engine: ConnectionEngine, columns: usize) -> usize {
    let parameters = if engine == ConnectionEngine::Sqlite {
        32_766
    } else {
        65_535
    };
    (parameters / columns.max(1)).min(MAX_BATCH_ROWS)
}

/// A multi-row insert of the columns that are not generated, with `$n` placeholders on PostgreSQL
/// and `?` elsewhere. `identity` is whether the table has a PostgreSQL identity column.
pub(crate) fn insert_sql(
    engine: ConnectionEngine,
    table: &str,
    columns: &[Column],
    rows: usize,
    identity: bool,
) -> Result<String, ValueProblem> {
    let copied = copied(columns)?;
    let width = copied.len();
    if rows == 0 || rows > batch_rows(engine, width) {
        return Err(ValueProblem::OutOfRange);
    }
    let names = copied
        .iter()
        .map(|column| quote(engine, &column.name))
        .collect::<Result<Vec<_>, _>>()?;
    let groups: Vec<String> = (0..rows)
        .map(|row| {
            let places: Vec<String> = (0..width)
                .map(|column| {
                    if engine == ConnectionEngine::Postgres {
                        format!("${}", row * width + column + 1)
                    } else {
                        "?".to_owned()
                    }
                })
                .collect();
            format!("({})", places.join(", "))
        })
        .collect();
    let overriding = if identity && engine == ConnectionEngine::Postgres {
        " OVERRIDING SYSTEM VALUE"
    } else {
        ""
    };
    Ok(format!(
        "INSERT INTO {} ({}){overriding} VALUES {}",
        quote(engine, table)?,
        names.join(", "),
        groups.join(", ")
    ))
}
