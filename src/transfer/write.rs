//! Writes rows in batches.

use laravel::db::{self, AssertSqlSafe, Query};

use super::cell::Cell;
use super::error::{TransferResult, failed, refused};
use super::family::Column;
use super::quote::{batch_rows, insert_sql, quote};
use super::session::Session;

/// A batch ends when its values take this much.
const MAX_BATCH_BYTES: usize = 1024 * 1024;

/// The rows of one table that wait to be written.
pub(crate) struct Writer<'a> {
    table: &'a str,
    columns: &'a [Column],
    identity: bool,
    most: usize,
    rows: Vec<Vec<Cell>>,
    bytes: usize,
}

impl<'a> Writer<'a> {
    pub(crate) fn new(
        session: &Session,
        table: &'a str,
        columns: &'a [Column],
        identity: bool,
    ) -> Self {
        Self {
            table,
            columns,
            identity,
            most: batch_rows(session.engine, columns.len()),
            rows: Vec::new(),
            bytes: 0,
        }
    }

    /// Adds a row; `true` when the batch was written.
    pub(crate) async fn push(
        &mut self,
        session: &mut Session,
        row: Vec<Cell>,
    ) -> TransferResult<bool> {
        self.bytes += row.iter().map(size).sum::<usize>();
        self.rows.push(row);
        if self.rows.len() < self.most && self.bytes < MAX_BATCH_BYTES {
            return Ok(false);
        }
        self.flush(session).await?;
        Ok(true)
    }

    pub(crate) async fn flush(&mut self, session: &mut Session) -> TransferResult {
        if self.rows.is_empty() {
            return Ok(());
        }
        let table = self.table;
        let count = self.rows.len();
        let sql = insert_sql(session.engine, table, self.columns, count, self.identity)
            .map_err(|problem| refused(format!("table {table:?}: {problem}")))?;
        let mut query = session.tx.query(AssertSqlSafe(sql));
        for cell in self.rows.drain(..).flatten() {
            query = bind(query, cell);
        }
        self.bytes = 0;
        query.statement().await.map_err(|error| {
            if db::is_unique_violation(&error) {
                return refused(format!(
                    "table {table:?}: two rows are the same for a unique key of the new database \
                     (MySQL and MariaDB compare text without case)"
                ));
            }
            failed(format!("writing to table {table:?}"))(error)
        })?;
        Ok(())
    }
}

fn size(cell: &Cell) -> usize {
    match cell {
        Cell::Text(text) => text.len(),
        Cell::Bytes(bytes) => bytes.len(),
        _ => 8,
    }
}

fn bind(query: Query<'_>, cell: Cell) -> Query<'_> {
    match cell {
        Cell::Null => query.bind(None::<String>),
        Cell::Bool(value) => query.bind(value),
        Cell::Int(value) => query.bind(value),
        Cell::UInt(value) => query.bind(value),
        Cell::Real(value) => query.bind(value),
        Cell::Text(value) => query.bind(value),
        Cell::Bytes(value) => query.bind(value),
    }
}

/// Empties a table of the new database: its migrations may have put rows in it.
pub(crate) async fn empty(session: &mut Session, table: &str) -> TransferResult {
    let name = quote(session.engine, table).map_err(|problem| refused(problem.to_string()))?;
    session
        .tx
        .query(AssertSqlSafe(format!("DELETE FROM {name}")))
        .statement()
        .await
        .map_err(failed(format!("emptying table {table:?}")))?;
    Ok(())
}
