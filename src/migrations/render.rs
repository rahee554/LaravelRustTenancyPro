//! Test helper: renders a central migration's blueprint as SQL for the SQLite and MySQL dialects,
//! without a database server (`Change::to_sql` only compiles; the MySQL connection is never opened).

use laravel::config::database::{ConnectionConfig, Database};
use laravel::db::DatabaseManager;
use laravel::db::schema::Blueprint;

const SQLITE: &str = "sqlite::memory:";
const MYSQL: &str = "mysql://user:pass@127.0.0.1:3306/central";

/// The statements `define` compiles to for `table`, on a connection created from `url`: the table's
/// creation, or with `change` its alteration.
fn render(url: &str, table: &str, define: fn(&mut Blueprint), change: bool) -> String {
    let manager = DatabaseManager::new(&Database::default(), std::env::temp_dir());
    let connection = manager
        .connect(ConnectionConfig::new(url))
        .expect("connection config is accepted");
    let schema = connection.schema();
    let sql = if change {
        schema.alter(table, define).to_sql()
    } else {
        schema.create(table, define).to_sql()
    };
    sql.expect("the blueprint compiles for this dialect")
        .join("\n")
}

/// SQL for the SQLite dialect, joined with newlines.
pub(crate) fn sqlite(table: &str, define: fn(&mut Blueprint)) -> String {
    render(SQLITE, table, define, false)
}

/// SQL for the MySQL dialect, joined with newlines.
pub(crate) fn mysql(table: &str, define: fn(&mut Blueprint)) -> String {
    render(MYSQL, table, define, false)
}

/// SQL that changes an existing table, for the SQLite dialect.
pub(crate) fn sqlite_change(table: &str, define: fn(&mut Blueprint)) -> String {
    render(SQLITE, table, define, true)
}

/// SQL that changes an existing table, for the MySQL dialect.
pub(crate) fn mysql_change(table: &str, define: fn(&mut Blueprint)) -> String {
    render(MYSQL, table, define, true)
}
