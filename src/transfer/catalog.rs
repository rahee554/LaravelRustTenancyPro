//! What a tenant's database holds: its tables, columns, keys and the things a move cannot carry.

mod mysql;
mod postgres;
mod sqlite;

use laravel::db::Transaction;

use super::error::{TransferError, TransferResult, failed};
use super::family::Column;
use crate::pool::ConnectionEngine;

/// The tables that are never copied, compared or counted: the framework's record of the migrations
/// that ran, which the target's own migration run writes, and the mark of the tenant the database
/// belongs to ([`crate::identity`]), which the move writes.
pub(crate) fn is_own(table: &str) -> bool {
    table == "migrations" || table == crate::identity::MARK_TABLE
}

/// One foreign key, by the columns it joins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ForeignKey {
    pub(crate) columns: Vec<String>,
    pub(crate) to_table: String,
    pub(crate) to_columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Table {
    pub(crate) name: String,
    pub(crate) columns: Vec<Column>,
    /// The column that numbers new rows.
    pub(crate) counter: Option<String>,
    /// PostgreSQL: a column that is `GENERATED .. AS IDENTITY`.
    pub(crate) identity: bool,
    pub(crate) foreign_keys: Vec<ForeignKey>,
}

/// One database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Catalog {
    pub(crate) engine: ConnectionEngine,
    /// By name. Without the tables of [`is_own`].
    pub(crate) tables: Vec<Table>,
    /// What cannot be moved, with the table it belongs to, in words for the operator.
    pub(crate) problems: Vec<(String, String)>,
    /// What is not moved and does not stop a move, such as views.
    pub(crate) notes: Vec<String>,
}

impl Catalog {
    fn new(engine: ConnectionEngine) -> Self {
        Self {
            engine,
            tables: Vec::new(),
            problems: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn problem(&mut self, table: &str, what: impl Into<String>) {
        self.problems.push((table.to_owned(), what.into()));
    }

    pub(crate) fn table(&self, name: &str) -> Option<&Table> {
        self.tables.iter().find(|table| table.name == name)
    }

    /// Every problem of a table that is not in `skip`, as one refusal.
    pub(crate) fn check(&self, side: &str, skip: &[String]) -> TransferResult {
        let found: Vec<String> = self
            .problems
            .iter()
            .filter(|(table, _)| !skip.contains(table))
            .map(|(table, what)| format!("table {table:?}: {what}"))
            .collect();
        if found.is_empty() {
            return Ok(());
        }
        Err(TransferError::Refused(format!(
            "the {side} database holds what cannot be carried over: {}",
            found.join("; ")
        )))
    }
}

/// Reads the catalog on an open transaction, so it describes what that transaction reads.
pub(crate) async fn read(
    tx: &mut Transaction<'static>,
    engine: ConnectionEngine,
) -> TransferResult<Catalog> {
    let mut catalog = match engine {
        ConnectionEngine::Sqlite => sqlite::read(tx).await,
        ConnectionEngine::Postgres => postgres::read(tx).await,
        ConnectionEngine::MySql | ConnectionEngine::MariaDb => mysql::read(tx, engine).await,
    }
    .map_err(failed("reading the tables and columns"))?;
    catalog.tables.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(catalog)
}

/// The type name before a parenthesis, and what is between the parentheses.
fn split_type(declared: &str) -> (String, String) {
    let lower = declared.trim().to_ascii_lowercase();
    match lower.split_once('(') {
        Some((name, rest)) => (
            name.trim().to_owned(),
            rest.trim_end().trim_end_matches(')').to_owned(),
        ),
        None => (lower, String::new()),
    }
}

/// Rows of `(table, key, column, to_table, to_column)`, ordered by key and position, as keys.
fn attach_keys(catalog: &mut Catalog, rows: Vec<(String, String, String, String, String)>) {
    let mut last = None;
    for (table, key, column, to_table, to_column) in rows {
        let Some(found) = catalog.tables.iter_mut().find(|t| t.name == table) else {
            continue;
        };
        let id = (table, key);
        if last.as_ref() != Some(&id) {
            found.foreign_keys.push(ForeignKey {
                columns: Vec::new(),
                to_table,
                to_columns: Vec::new(),
            });
            last = Some(id);
        }
        if let Some(key) = found.foreign_keys.last_mut() {
            key.columns.push(column);
            key.to_columns.push(to_column);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_problem_stops_a_move_unless_its_table_is_skipped() {
        let mut catalog = Catalog::new(ConnectionEngine::MySql);
        assert!(catalog.check("source", &[]).is_ok());
        catalog.problem("shapes", "column \"at\" is a point");
        let text = catalog.check("source", &[]).unwrap_err().to_string();
        assert!(text.contains("shapes") && text.contains("point"), "{text}");
        assert!(catalog.check("source", &["shapes".into()]).is_ok());
    }

    #[test]
    fn a_type_is_split_from_its_arguments() {
        assert_eq!(split_type(" TINYINT(1) "), ("tinyint".into(), "1".into()));
        assert_eq!(split_type("double"), ("double".into(), String::new()));
    }

    #[test]
    fn a_key_of_two_columns_stays_one_key() {
        let mut catalog = Catalog::new(ConnectionEngine::MySql);
        catalog.tables.push(Table {
            name: "lines".into(),
            columns: Vec::new(),
            counter: None,
            identity: false,
            foreign_keys: Vec::new(),
        });
        let row = |key: &str, column: &str| {
            let text = |t: &str| t.to_owned();
            (
                text("lines"),
                text(key),
                text(column),
                text("orders"),
                text(column),
            )
        };
        attach_keys(
            &mut catalog,
            vec![row("a", "x"), row("a", "y"), row("b", "z")],
        );
        let keys = &catalog.tables[0].foreign_keys;
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].columns, ["x", "y"]);
    }
}
