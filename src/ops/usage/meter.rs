//! The database sizes of the four engines.
//!
//! | Engine | Size | Tables |
//! |---|---|---|
//! | MySQL, MariaDB | `information_schema.tables`: `data_length + index_length` (estimates) | `information_schema.tables` |
//! | PostgreSQL | `pg_database_size()` | `pg_catalog.pg_tables` outside the system schemas |
//! | SQLite | the length of the database file plus its `-wal` file | `sqlite_schema` |
//!
//! Each tenant is measured on the engine stored with it, or on the default one (ADR-0012). The server
//! engines are asked with the tenant's own login, on a connection that is closed again.

use laravel::config::database::ConnectionConfig;
use laravel::db;

use super::{DatabaseMeter, DatabaseUsage};
use crate::backend::BoxFuture;
use crate::middleware::{ConnectionSettings, TenantEngine, TenantEngines};
use crate::pool::ConnectionEngine;
use crate::tenant::{Tenant, TenantDatabase, TenantId, TenantStatus};

#[cfg(feature = "admin-console")]
mod detail;
#[cfg(feature = "admin-console")]
pub(crate) use detail::{Detail, RELATION_LIMIT, Relations, SPLIT_LIMIT};

const MYSQL_BYTES: &str = "SELECT CAST(COALESCE(SUM(data_length + index_length), 0) AS SIGNED) \
     FROM information_schema.tables WHERE table_schema = DATABASE()";
const MYSQL_TABLES: &str = "SELECT COUNT(*) FROM information_schema.tables \
     WHERE table_schema = DATABASE() AND table_type IN ('BASE TABLE', 'SYSTEM VERSIONED')";
#[cfg(feature = "postgres")]
const PG_BYTES: &str = "SELECT pg_catalog.pg_database_size(pg_catalog.current_database())::bigint";
#[cfg(feature = "postgres")]
const PG_TABLES: &str = "SELECT count(*)::bigint FROM pg_catalog.pg_tables \
     WHERE schemaname NOT IN ('pg_catalog', 'information_schema')";
#[cfg(feature = "sqlite")]
const SQLITE_TABLES: &str = "SELECT count(*) FROM sqlite_schema \
     WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'";

/// [`DatabaseMeter`] for the engines the application serves.
#[derive(Debug, Clone)]
pub struct EngineMeter {
    engines: Option<TenantEngines>,
    settings: ConnectionSettings,
}

impl EngineMeter {
    /// `engines` as the application registered them; with `None` no database is measured, because
    /// no engine is guessed. `settings` holds the timeouts that bound an unreachable server.
    pub fn new(engines: Option<TenantEngines>, settings: ConnectionSettings) -> Self {
        Self { engines, settings }
    }

    async fn run(
        &self,
        id: &TenantId,
        db: &TenantDatabase,
        limit: std::time::Duration,
    ) -> Result<DatabaseUsage, String> {
        let engines = self
            .engines
            .as_ref()
            .ok_or_else(|| "no tenant database engine is registered".to_owned())?;
        let engine = engines.resolve(db).map_err(|e| e.to_string())?;
        // The status only completes the record the connection is built from.
        let tenant = Tenant {
            id: id.clone(),
            status: TenantStatus::Active,
            database: db.clone(),
        };
        engine.ready(id, &db.name).await;
        let config = || {
            engine
                .connection_config(&self.settings, &tenant, 1)
                .map_err(|e| e.to_string())
                .map(|config| crate::ops::bounded::metered(config, limit))
        };
        match engine {
            TenantEngine::MySql | TenantEngine::MariaDb => {
                ask(config()?, MYSQL_BYTES, MYSQL_TABLES)
                    .await
                    .map_err(|e| redacted(&e, db))
            }
            #[cfg(feature = "postgres")]
            TenantEngine::Postgres(_) => ask(config()?, PG_BYTES, PG_TABLES)
                .await
                .map_err(|e| redacted(&e, db)),
            #[cfg(feature = "sqlite")]
            TenantEngine::Sqlite(files) => {
                let file = crate::sqlite::TenantFile::for_tenant(files, id, &db.name)
                    .map_err(|e| e.to_string())?;
                // Before the file is opened: closing a connection can fold the -wal file in.
                let bytes = sqlite_bytes(file.path())?;
                let config = config()?;
                // Fixed text: a driver message can hold the file's path.
                let unreadable = |_| "the tenant's SQLite file cannot be read".to_owned();
                let conn = db::manager().connect(config).map_err(unreadable)?;
                let tables = number(&conn, SQLITE_TABLES).await;
                conn.close().await;
                Ok(DatabaseUsage {
                    bytes,
                    tables: tables.map_err(unreadable)?,
                })
            }
        }
    }
}

impl DatabaseMeter for EngineMeter {
    fn engine(&self, db: &TenantDatabase) -> Option<ConnectionEngine> {
        let default = || Some(self.engines.as_ref()?.default_engine().kind());
        db.engine.or_else(default)
    }

    fn measure<'a>(
        &'a self,
        tenant: &'a TenantId,
        db: &'a TenantDatabase,
    ) -> BoxFuture<'a, Result<DatabaseUsage, String>> {
        Box::pin(self.run(tenant, db, crate::ops::bounded::USAGE))
    }
}

/// The length of the database file and, when there is one, of its `-wal` file.
#[cfg(feature = "sqlite")]
fn sqlite_bytes(path: &std::path::Path) -> Result<u64, String> {
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => "the tenant has no SQLite file".to_owned(),
        kind => format!("the tenant's SQLite file cannot be read ({kind:?})"),
    };
    let main = std::fs::symlink_metadata(path).map_err(failed)?.len();
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let log = match std::fs::symlink_metadata(wal) {
        Ok(m) if m.is_file() => m.len(),
        Ok(_) => 0,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => return Err(failed(e)),
    };
    Ok(main.saturating_add(log))
}

async fn number(conn: &db::Connection, sql: &'static str) -> laravel::Result<u64> {
    let value = conn
        .query(sql)
        .use_write_connection()
        .scalar::<i64>()
        .await?;
    value
        .and_then(|n| u64::try_from(n).ok())
        .ok_or_else(|| laravel::Error::msg("the server gave no size"))
}

async fn ask(
    config: ConnectionConfig,
    bytes: &'static str,
    tables: &'static str,
) -> laravel::Result<DatabaseUsage> {
    let conn = db::manager().connect(config)?;
    let answer = async {
        Ok(DatabaseUsage {
            bytes: number(&conn, bytes).await?,
            tables: number(&conn, tables).await?,
        })
    }
    .await;
    conn.close().await;
    answer
}

fn redacted(error: &laravel::Error, db: &TenantDatabase) -> String {
    let text = format!("the database cannot be measured: {error}");
    match db.password.expose() {
        "" => text,
        password => text.replace(password, "[redacted]"),
    }
}
