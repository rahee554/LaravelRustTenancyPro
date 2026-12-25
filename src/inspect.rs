//! The structure and size of one database, read only, on a connection that is never registered
//! and is closed afterwards. Column defaults are not read into the result: they can hold secrets.

use std::time::Duration;

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection, Driver};

/// Tables listed per database; a larger one is shown as cut short.
const MAX_TABLES: usize = 200;

#[derive(Debug)]
pub(crate) struct Column {
    pub(crate) name: String,
    pub(crate) type_name: String,
    pub(crate) nullable: bool,
    pub(crate) auto_increment: bool,
}

#[derive(Debug)]
pub(crate) struct Index {
    pub(crate) name: String,
    pub(crate) columns: Vec<String>,
    pub(crate) unique: bool,
    pub(crate) primary: bool,
}

#[derive(Debug)]
pub(crate) struct ForeignKey {
    pub(crate) columns: Vec<String>,
    pub(crate) table: String,
    pub(crate) foreign_columns: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct Table {
    pub(crate) name: String,
    /// The engine's estimate; exact on SQLite.
    pub(crate) rows: Option<i64>,
    pub(crate) columns: Vec<Column>,
    pub(crate) indexes: Vec<Index>,
    pub(crate) foreign_keys: Vec<ForeignKey>,
}

#[derive(Debug)]
pub(crate) struct Structure {
    pub(crate) engine: &'static str,
    pub(crate) size_bytes: Option<i64>,
    pub(crate) tables: Vec<Table>,
    /// How many tables the database has, which may be more than are listed.
    pub(crate) table_count: usize,
}

/// Why a database was not read. Neither case carries the driver's message, which can name hosts,
/// users and paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unread {
    Unreachable,
    TooSlow,
}

/// The name of a driver as pages show it.
pub(crate) const fn engine_name(driver: Driver) -> &'static str {
    match driver {
        Driver::Sqlite => "SQLite",
        Driver::MySql => "MySQL",
        Driver::MariaDb => "MariaDB",
        Driver::Postgres => "PostgreSQL",
    }
}

/// Reads the database of `config` within `limit`.
pub(crate) async fn inspect(
    config: ConnectionConfig,
    limit: Duration,
) -> Result<Structure, Unread> {
    let conn = db::manager()
        .connect(crate::ops::bounded::bounded(
            config,
            crate::ops::bounded::CONSOLE,
        ))
        .map_err(|_| Unread::Unreachable)?;
    let outcome = laravel::task::timeout(limit, read(&conn)).await;
    match outcome {
        Ok(read) => {
            // Waited for: a SQLite file closed in the background stays locked for a moment, and
            // whoever acts on the page right after it was read would meet that lock.
            conn.close().await;
            read.map_err(|_| Unread::Unreachable)
        }
        Err(_) => {
            // Not `close`: that could wait for the statement that was just given up on.
            conn.disconnect();
            Err(Unread::TooSlow)
        }
    }
}

async fn read(conn: &Connection) -> laravel::Result<Structure> {
    let driver = conn.driver();
    let mut names: Vec<String> = conn
        .schema()
        .tables()
        .await?
        .into_iter()
        .map(|table| table.name)
        .filter(|name| !name.starts_with("sqlite_"))
        .collect();
    names.sort();
    let table_count = names.len();
    names.truncate(MAX_TABLES);
    let mut tables = Vec::with_capacity(names.len());
    for name in names {
        let columns = conn
            .schema()
            .columns(name.as_str())
            .await?
            .into_iter()
            .map(|column| Column {
                name: column.name,
                type_name: column.type_name,
                nullable: column.nullable,
                auto_increment: column.auto_increment,
            })
            .collect();
        let indexes = conn
            .schema()
            .indexes(name.as_str())
            .await?
            .into_iter()
            .map(|index| Index {
                name: index.name,
                columns: index.columns,
                unique: index.unique,
                primary: index.primary,
            })
            .collect();
        let foreign_keys = conn
            .schema()
            .foreign_keys(name.as_str())
            .await?
            .into_iter()
            .map(|key| ForeignKey {
                columns: key.columns,
                table: key.foreign_table,
                foreign_columns: key.foreign_columns,
            })
            .collect();
        let rows = rows(conn, driver, &name).await?;
        tables.push(Table {
            name,
            rows,
            columns,
            indexes,
            foreign_keys,
        });
    }
    Ok(Structure {
        engine: engine_name(driver),
        size_bytes: size(conn, driver).await?,
        tables,
        table_count,
    })
}

async fn rows(conn: &Connection, driver: Driver, table: &str) -> laravel::Result<Option<i64>> {
    let estimate = match driver {
        Driver::Sqlite => {
            let count = conn.table(table).count().await?;
            return Ok(i64::try_from(count).ok());
        }
        Driver::MySql | Driver::MariaDb => {
            "SELECT CAST(table_rows AS SIGNED) FROM information_schema.tables \
             WHERE table_schema = DATABASE() AND table_name = ?"
        }
        Driver::Postgres => {
            "SELECT CAST(c.reltuples AS BIGINT) FROM pg_class c \
             WHERE c.relname = ? AND pg_table_is_visible(c.oid)"
        }
    };
    let rows = conn.query(estimate).bind(table).scalar::<i64>().await?;
    // PostgreSQL says -1 for a table it has never analysed.
    Ok(rows.filter(|rows| *rows >= 0))
}

async fn size(conn: &Connection, driver: Driver) -> laravel::Result<Option<i64>> {
    let sql = match driver {
        Driver::Sqlite => {
            let pages = conn.query("PRAGMA page_count").scalar::<i64>().await?;
            let bytes = conn.query("PRAGMA page_size").scalar::<i64>().await?;
            return Ok(pages
                .zip(bytes)
                .map(|(pages, bytes)| pages.saturating_mul(bytes)));
        }
        Driver::MySql | Driver::MariaDb => {
            "SELECT CAST(COALESCE(SUM(data_length + index_length), 0) AS SIGNED) \
             FROM information_schema.tables WHERE table_schema = DATABASE()"
        }
        Driver::Postgres => "SELECT CAST(pg_database_size(current_database()) AS BIGINT)",
    };
    conn.query(sql).scalar::<i64>().await
}
