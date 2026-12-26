//! The number the next new row gets. It is carried over: an id that was given out and deleted must
//! not be given out again.

use laravel::db::AssertSqlSafe;

use super::catalog::Table;
use super::error::{TransferResult, failed, refused};
use super::family::{Family, is_mysql};
use super::quote::quote;
use super::session::Session;
use crate::pool::ConnectionEngine;

const READING: &str = "reading a table's next id";

/// The next id of a table that has a counter, as its server says.
pub(crate) async fn read(session: &mut Session, table: &Table) -> TransferResult<Option<i128>> {
    let Some(counter) = &table.counter else {
        return Ok(None);
    };
    let found = match session.engine {
        ConnectionEngine::Sqlite => session
            .tx
            .query("SELECT CAST(seq AS TEXT) FROM sqlite_sequence WHERE name = ?")
            .bind(table.name.as_str())
            .scalar::<String>()
            .await
            .map_err(failed(READING))?
            .and_then(|text| text.parse::<i128>().ok())
            .map(|last| last + 1),
        ConnectionEngine::Postgres => {
            let sequence = sequence(session, table, counter).await?;
            session
                .tx
                .query(AssertSqlSafe(format!(
                    "SELECT (last_value::numeric + is_called::int)::text FROM {sequence}"
                )))
                .scalar::<String>()
                .await
                .map_err(failed(READING))?
                .and_then(|text| text.parse::<i128>().ok())
        }
        _ => session
            .tx
            .query(
                "SELECT CAST(AUTO_INCREMENT AS CHAR) FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ?",
            )
            .bind(table.name.as_str())
            .scalar::<Option<String>>()
            .await
            .map_err(failed(READING))?
            .flatten()
            .and_then(|text| text.parse::<i128>().ok()),
    };
    Ok(Some(found.unwrap_or(1)))
}

/// The sequence behind a column, quoted by the server.
async fn sequence(session: &mut Session, table: &Table, counter: &str) -> TransferResult<String> {
    session
        .tx
        .query(
            "SELECT pg_catalog.pg_get_serial_sequence(\
             pg_catalog.quote_ident(pg_catalog.current_schema()) || '.' || \
             pg_catalog.quote_ident($1::text), $2::text)",
        )
        .bind(table.name.as_str())
        .bind(counter)
        .scalar::<Option<String>>()
        .await
        .map_err(failed(READING))?
        .flatten()
        .ok_or_else(|| refused(format!("table {:?} has no sequence", table.name)))
}

/// The largest id in the table.
async fn largest(session: &mut Session, table: &Table, counter: &str) -> TransferResult<i128> {
    let engine = session.engine;
    let bad = |problem: super::family::ValueProblem| refused(problem.to_string());
    let column = quote(engine, counter).map_err(bad)?;
    let kind = if is_mysql(engine) { "CHAR" } else { "TEXT" };
    let sql = format!(
        "SELECT CAST(MAX({column}) AS {kind}) FROM {}",
        quote(engine, &table.name).map_err(bad)?
    );
    let found = session
        .tx
        .query(AssertSqlSafe(sql))
        .scalar::<Option<String>>()
        .await
        .map_err(failed(READING))?
        .flatten();
    Ok(found.and_then(|text| text.parse().ok()).unwrap_or(0))
}

/// The largest id the column holds.
fn ceiling(engine: ConnectionEngine, table: &Table, counter: &str) -> i128 {
    let family = table
        .columns
        .iter()
        .find(|column| column.name == counter)
        .map(|column| column.family);
    match family {
        Some(Family::Integer { bytes, unsigned })
            if engine != ConnectionEngine::Sqlite && (1..=8).contains(&bytes) =>
        {
            let bits = u32::from(bytes) * 8 - u32::from(!unsigned);
            (1_i128 << bits) - 1
        }
        _ => i128::from(i64::MAX),
    }
}

/// Sets the next id of a table of the new database to `source`'s, or past its largest id when that
/// is higher. MySQL does it with DDL, which ends a transaction: that statement is returned, for the
/// caller to run on its own.
pub(crate) async fn carry(
    session: &mut Session,
    table: &Table,
    source: Option<i128>,
) -> TransferResult<Option<String>> {
    let Some(counter) = &table.counter else {
        return Ok(None);
    };
    let engine = session.engine;
    let most = ceiling(engine, table, counter);
    let wanted = wanted(session, table, counter, source).await?;
    let setting = || format!("setting the next id of table {:?}", table.name);
    // A counter that is used up stays used up.
    let used_up = wanted > most;
    let next = wanted.min(most);
    match engine {
        ConnectionEngine::Sqlite => {
            let last = i64::try_from(if used_up { most } else { next - 1 }).unwrap_or(i64::MAX);
            session
                .tx
                .query("DELETE FROM sqlite_sequence WHERE name = ?")
                .bind(table.name.as_str())
                .statement()
                .await
                .map_err(failed(setting()))?;
            session
                .tx
                .query("INSERT INTO sqlite_sequence (name, seq) VALUES (?, ?)")
                .bind(table.name.as_str())
                .bind(last)
                .statement()
                .await
                .map_err(failed(setting()))?;
            Ok(None)
        }
        ConnectionEngine::Postgres => {
            let sequence = sequence(session, table, counter).await?;
            session
                .tx
                .query("SELECT pg_catalog.setval($1::text::regclass, $2::bigint, $3::boolean)")
                .bind(sequence)
                .bind(i64::try_from(next).unwrap_or(i64::MAX))
                .bind(used_up)
                .scalar::<i64>()
                .await
                .map_err(failed(setting()))?;
            Ok(None)
        }
        _ => Ok(Some(format!(
            "ALTER TABLE {} AUTO_INCREMENT = {next}",
            quote(engine, &table.name).map_err(|p| refused(p.to_string()))?,
        ))),
    }
}

async fn wanted(
    session: &mut Session,
    table: &Table,
    counter: &str,
    source: Option<i128>,
) -> TransferResult<i128> {
    let past = largest(session, table, counter).await? + 1;
    Ok(source.unwrap_or(1).max(past).max(1))
}

/// Refuses when the next id of the new database could give out an id again.
pub(crate) async fn check(
    session: &mut Session,
    table: &Table,
    source: Option<i128>,
) -> TransferResult {
    let Some(counter) = &table.counter else {
        return Ok(());
    };
    let most = ceiling(session.engine, table, counter);
    let wanted = wanted(session, table, counter, source).await?;
    let now = read(session, table).await?.unwrap_or(0);
    if now < wanted.min(most) {
        return Err(refused(format!(
            "the next id of table {:?} was not carried over",
            table.name
        )));
    }
    Ok(())
}
