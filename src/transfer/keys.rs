//! Foreign keys. PostgreSQL's are dropped for the copy and added again, which checks every row.
//! The other engines copy with their checks off, so every key is asked about afterwards.

use laravel::db::AssertSqlSafe;

use super::catalog::{Catalog, ForeignKey, Table};
use super::error::{TransferError, TransferResult, failed, refused};
use super::family::ValueProblem;
use super::quote::quote;
use super::session::Session;
use crate::pool::ConnectionEngine;

const DEFINED: &str = "SELECT c.relname::text, k.conname::text, \
     pg_catalog.pg_get_constraintdef(k.oid) FROM pg_catalog.pg_constraint k \
     JOIN pg_catalog.pg_class c ON c.oid = k.conrelid \
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
     WHERE k.contype = 'f' AND n.nspname = pg_catalog.current_schema() \
     ORDER BY c.relname, k.conname";

/// The keys taken off a PostgreSQL database, as the statements that put them back.
pub(crate) struct TakenOff(Vec<String>);

fn unnamed(problem: ValueProblem) -> TransferError {
    refused(problem.to_string())
}

pub(crate) async fn take_off(target: &mut Session) -> TransferResult<TakenOff> {
    let engine = target.engine;
    let mut again = Vec::new();
    if engine != ConnectionEngine::Postgres {
        return Ok(TakenOff(again));
    }
    let doing = "taking the foreign keys off for the copy";
    let found: Vec<(String, String, String)> = target
        .tx
        .query(DEFINED)
        .select_as()
        .await
        .map_err(failed(doing))?;
    for (table, name, definition) in found {
        let table = quote(engine, &table).map_err(unnamed)?;
        let name = quote(engine, &name).map_err(unnamed)?;
        target
            .tx
            .query(AssertSqlSafe(format!(
                "ALTER TABLE {table} DROP CONSTRAINT {name}"
            )))
            .statement()
            .await
            .map_err(failed(doing))?;
        again.push(format!(
            "ALTER TABLE {table} ADD CONSTRAINT {name} {definition}"
        ));
    }
    Ok(TakenOff(again))
}

pub(crate) async fn put_back(target: &mut Session, taken: TakenOff) -> TransferResult {
    for statement in taken.0 {
        target
            .tx
            .query(AssertSqlSafe(statement))
            .statement()
            .await
            .map_err(failed(
                "adding a foreign key again (a row may name one that is missing)",
            ))?;
    }
    Ok(())
}

/// Refuses when a row names one that is not there. Tables in `skip` are not asked about.
pub(crate) async fn check(
    session: &mut Session,
    catalog: &Catalog,
    side: &str,
    skip: &[String],
) -> TransferResult {
    let engine = session.engine;
    if engine == ConnectionEngine::Sqlite {
        let broken: Vec<(String, String)> = session
            .tx
            .query("SELECT DISTINCT \"table\", \"parent\" FROM pragma_foreign_key_check")
            .select_as()
            .await
            .map_err(failed("checking the foreign keys"))?;
        return match broken.into_iter().find(|(table, _)| !skip.contains(table)) {
            Some((table, parent)) => Err(orphans(side, &table, &parent)),
            None => Ok(()),
        };
    }
    for table in catalog.tables.iter().filter(|t| !skip.contains(&t.name)) {
        for key in &table.foreign_keys {
            let sql = orphan_sql(engine, table, key).map_err(unnamed)?;
            let found = session
                .tx
                .query(AssertSqlSafe(sql))
                .scalar::<i64>()
                .await
                .map_err(failed("checking the foreign keys"))?;
            if found != Some(0) {
                return Err(orphans(side, &table.name, &key.to_table));
            }
        }
    }
    Ok(())
}

fn orphans(side: &str, table: &str, parent: &str) -> TransferError {
    refused(format!(
        "the {side} database has rows in table {table:?} that name a missing row of {parent:?}"
    ))
}

fn orphan_sql(
    engine: ConnectionEngine,
    table: &Table,
    key: &ForeignKey,
) -> Result<String, ValueProblem> {
    let mut joined = Vec::new();
    let mut set = Vec::new();
    for (own, other) in key.columns.iter().zip(&key.to_columns) {
        let own = quote(engine, own)?;
        joined.push(format!("p.{} = c.{own}", quote(engine, other)?));
        set.push(format!("c.{own} IS NOT NULL"));
    }
    Ok(format!(
        "SELECT COUNT(*) FROM {} c WHERE {} AND NOT EXISTS (SELECT 1 FROM {} p WHERE {})",
        quote(engine, &table.name)?,
        set.join(" AND "),
        quote(engine, &key.to_table)?,
        joined.join(" AND ")
    ))
}
