//! Test helper: renders a central migration's blueprint as SQL for the SQLite and MySQL dialects,
//! without a database server (`Change::to_sql` only compiles; the MySQL connection is never opened).

use laravel::config::database::{ConnectionConfig, Database};
use laravel::db::DatabaseManager;
use laravel::db::schema::Blueprint;

/// The statements `define` compiles to for `table`, on a connection created from `url`.
fn render(url: &str, table: &str, define: fn(&mut Blueprint)) -> Vec<String> {
    let manager = DatabaseManager::new(&Database::default(), std::env::temp_dir());
    let connection = manager
        .connect(ConnectionConfig::new(url))
        .expect("connection config is accepted");
    connection
        .schema()
        .create(table, define)
        .to_sql()
        .expect("the blueprint compiles for this dialect")
}

/// SQL for the SQLite dialect, joined with newlines.
pub(crate) fn sqlite(table: &str, define: fn(&mut Blueprint)) -> String {
    render("sqlite::memory:", table, define).join("\n")
}

/// SQL for the MySQL dialect, joined with newlines.
pub(crate) fn mysql(table: &str, define: fn(&mut Blueprint)) -> String {
    render("mysql://user:pass@127.0.0.1:3306/central", table, define).join("\n")
}
