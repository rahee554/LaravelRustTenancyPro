//! Reads a table row by row, as [`Cell`]s.

use futures_util::StreamExt as _;
use futures_util::stream::BoxStream;
use laravel::db::{AssertSqlSafe, Row};

use super::cell::Cell;
use super::error::{TransferResult, failed, refused};
use super::family::{Column, Family, is_mysql};
use super::quote::select_sql;
use super::row::Refused;
use super::session::Session;
use crate::pool::ConnectionEngine;

/// The rows of one table, read as they are asked for.
pub(crate) struct Reader<'a> {
    rows: BoxStream<'a, laravel::Result<Row>>,
    engine: ConnectionEngine,
    table: &'a str,
    columns: &'a [Column],
}

impl<'a> Reader<'a> {
    /// `columns` are the ones to read, in order; none is generated.
    pub(crate) fn open(
        session: &'a mut Session,
        table: &'a str,
        columns: &'a [Column],
    ) -> TransferResult<Self> {
        let engine = session.engine;
        let sql = select_sql(engine, table, columns, session.locks_rows())
            .map_err(|problem| refused(format!("table {table:?}: {problem}")))?;
        Ok(Self {
            rows: session.tx.query(AssertSqlSafe(sql)).cursor(),
            engine,
            table,
            columns,
        })
    }

    pub(crate) async fn next(&mut self) -> TransferResult<Option<Vec<Cell>>> {
        let reading = || format!("reading table {:?}", self.table);
        let Some(row) = self.rows.next().await else {
            return Ok(None);
        };
        let row = row.map_err(failed(reading()))?;
        let mut cells = Vec::with_capacity(self.columns.len());
        for (index, column) in self.columns.iter().enumerate() {
            let cell = if self.engine == ConnectionEngine::Sqlite {
                sqlite_cell(&row, index).map_err(failed(reading()))?
            } else {
                server_cell(&row, index, column, self.engine)
                    .map(Ok)
                    .map_err(failed(reading()))?
            };
            cells.push(cell.map_err(|problem| Refused {
                table: self.table.to_owned(),
                column: column.name.clone(),
                problem,
            })?);
        }
        Ok(Some(cells))
    }
}

type Read = laravel::Result<Result<Cell, super::family::ValueProblem>>;

/// Two columns for each value: its `typeof`, then the value.
fn sqlite_cell(row: &Row, index: usize) -> Read {
    let kind: String = row.try_get(2 * index)?;
    let at = 2 * index + 1;
    let value = match kind.as_str() {
        "null" => Cell::Null,
        "integer" => Cell::Int(row.try_get(at)?),
        "real" => Cell::Real(row.try_get(at)?),
        _ => Cell::Bytes(row.try_get(at)?),
    };
    Ok(Cell::from_sqlite(&kind, value))
}

fn server_cell(
    row: &Row,
    index: usize,
    column: &Column,
    engine: ConnectionEngine,
) -> laravel::Result<Cell> {
    let cell = match column.family {
        Family::Boolean => row.try_get::<Option<bool>>(index)?.map(Cell::Bool),
        Family::Integer { unsigned: true, .. } if is_mysql(engine) => {
            row.try_get::<Option<u64>>(index)?.map(Cell::UInt)
        }
        Family::Integer { .. } => row.try_get::<Option<i64>>(index)?.map(Cell::Int),
        Family::Float { .. } => row.try_get::<Option<f64>>(index)?.map(Cell::Real),
        Family::Binary { .. } => row.try_get::<Option<Vec<u8>>>(index)?.map(Cell::Bytes),
        // The select list reads all of these as text.
        _ => row.try_get::<Option<String>>(index)?.map(Cell::Text),
    };
    Ok(cell.unwrap_or(Cell::Null))
}
