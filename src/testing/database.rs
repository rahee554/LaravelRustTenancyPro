//! SQL on the throw-away database files: making a tenant's tables and checking its rows. These
//! open the file directly, so they need no application and no tenant connection.

use std::path::Path;

use super::TestTenants;
use crate::identifiers::validate_identifier;

pub(super) fn execute(path: &Path, sql: &str) {
    rusqlite::Connection::open(path)
        .and_then(|connection| connection.execute_batch(sql))
        .expect("run SQL on a test database");
}

impl TestTenants {
    /// Runs `sql` (one or more statements) on the database of tenant `id`, to make its tables and
    /// rows. A `sessions` table is there already.
    ///
    /// # Panics
    ///
    /// Panics for an unknown id or when the SQL fails.
    pub fn sql(&self, id: &str, sql: &str) {
        execute(&self.file(self.find(id).1), sql);
    }

    /// Asserts that the values of `column` in tenant `id`'s `table` are exactly `expected`, in any
    /// order: none of it missing and no row of another tenant beside it. Values are compared as
    /// text.
    ///
    /// # Panics
    ///
    /// Panics when the values differ, on an unknown id, on a name that is not a plain identifier,
    /// or when the table cannot be read.
    #[track_caller]
    pub fn assert_only_rows(&self, id: &str, table: &str, column: &str, expected: &[&str]) {
        validate_identifier(table).expect("a plain table name");
        validate_identifier(column).expect("a plain column name");
        let file = self.file(self.find(id).1);
        // Backticks: SQLite reads an unknown name in double quotes as a text value.
        let query = format!("SELECT CAST(`{column}` AS TEXT) FROM `{table}`");
        let read = rusqlite::Connection::open(file).and_then(|connection| {
            let mut statement = connection.prepare(&query)?;
            statement
                .query_map([], |row| row.get::<_, Option<String>>(0))?
                .collect::<Result<Vec<_>, _>>()
        });
        let mut found = read.expect("read the tenant's table");
        let mut wanted: Vec<Option<String>> = expected
            .iter()
            .map(|value| Some((*value).to_owned()))
            .collect();
        found.sort();
        wanted.sort();
        assert_eq!(
            found, wanted,
            "rows of `{table}.{column}` for tenant `{id}`"
        );
    }
}
