//! More than the total, for the admin console: data and index bytes, a row estimate, and the size
//! of each table and index. A part an engine cannot tell is `None`, never a guess.
//!
//! | Engine | Data and indexes | Per table | Per index |
//! |---|---|---|---|
//! | MySQL, MariaDB | `information_schema.tables` (estimates) | yes | not to a tenant's login |
//! | PostgreSQL | `pg_table_size` (with TOAST) and `pg_indexes_size` | yes | `pg_relation_size` |
//! | SQLite | the `dbstat` table, when the build has it | yes | yes |

use std::time::Duration;

use laravel::db::{self, Connection};

use super::{EngineMeter, redacted};
use crate::middleware::TenantEngine;
use crate::ops::bounded::{CONSOLE, metered};
use crate::tenant::{Tenant, TenantDatabase, TenantId, TenantStatus};

/// Most tables, and most indexes, listed for one database.
pub(crate) const RELATION_LIMIT: usize = 200;
/// How long the split into data and indexes may take, apart from the total.
pub(crate) const SPLIT_LIMIT: Duration = Duration::from_secs(4);

const MYSQL_SPLIT: &str = "SELECT CAST(COALESCE(SUM(data_length), 0) AS SIGNED), \
     CAST(COALESCE(SUM(index_length), 0) AS SIGNED), \
     CAST(COALESCE(SUM(table_rows), 0) AS SIGNED) \
     FROM information_schema.tables WHERE table_schema = DATABASE()";
const MYSQL_EACH: &str = "SELECT CAST(table_name AS CHAR), CAST(data_length AS SIGNED), \
     CAST(index_length AS SIGNED), CAST(table_rows AS SIGNED) \
     FROM information_schema.tables WHERE table_schema = DATABASE() \
     AND table_type IN ('BASE TABLE', 'SYSTEM VERSIONED') \
     ORDER BY COALESCE(data_length, 0) + COALESCE(index_length, 0) DESC LIMIT 200";
#[cfg(feature = "postgres")]
const PG_SPLIT: &str = "SELECT \
     COALESCE(SUM(pg_catalog.pg_table_size(c.oid)), 0)::bigint, \
     COALESCE(SUM(pg_catalog.pg_indexes_size(c.oid)), 0)::bigint, \
     COALESCE(SUM(GREATEST(c.reltuples, 0)), 0)::bigint \
     FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
     WHERE c.relkind IN ('r', 'm') AND n.nspname <> 'information_schema' \
     AND n.nspname NOT LIKE 'pg\\_%'";
#[cfg(feature = "postgres")]
const PG_EACH: &str = "SELECT (n.nspname || '.' || c.relname)::text, \
     pg_catalog.pg_table_size(c.oid)::bigint, pg_catalog.pg_indexes_size(c.oid)::bigint, \
     CASE WHEN c.reltuples < 0 THEN NULL ELSE c.reltuples::bigint END \
     FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
     WHERE c.relkind IN ('r', 'm') AND n.nspname <> 'information_schema' \
     AND n.nspname NOT LIKE 'pg\\_%' \
     ORDER BY pg_catalog.pg_total_relation_size(c.oid) DESC LIMIT 200";
#[cfg(feature = "postgres")]
const PG_INDEXES: &str = "SELECT i.relname::text, (n.nspname || '.' || t.relname)::text, \
     pg_catalog.pg_relation_size(i.oid)::bigint \
     FROM pg_catalog.pg_index x JOIN pg_catalog.pg_class i ON i.oid = x.indexrelid \
     JOIN pg_catalog.pg_class t ON t.oid = x.indrelid \
     JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace \
     WHERE n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg\\_%' \
     ORDER BY 3 DESC LIMIT 200";
#[cfg(feature = "sqlite")]
const SQLITE_SPLIT: &str = "SELECT \
     COALESCE(SUM(CASE WHEN m.type = 'index' THEN 0 ELSE d.pgsize END), 0), \
     COALESCE(SUM(CASE WHEN m.type = 'index' THEN d.pgsize ELSE 0 END), 0), \
     CAST(NULL AS INTEGER) \
     FROM dbstat d LEFT JOIN sqlite_schema m ON m.name = d.name \
     AND m.type IN ('table', 'index')";
#[cfg(feature = "sqlite")]
const SQLITE_EACH: &str = "WITH s AS (SELECT name, SUM(pgsize) AS bytes FROM dbstat GROUP BY name) \
     SELECT m.name, s.bytes, \
     (SELECT COALESCE(SUM(s2.bytes), 0) FROM sqlite_schema i JOIN s AS s2 ON s2.name = i.name \
      WHERE i.type = 'index' AND i.tbl_name = m.name), CAST(NULL AS INTEGER) \
     FROM sqlite_schema m LEFT JOIN s ON s.name = m.name \
     WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
     ORDER BY s.bytes DESC LIMIT 200";
#[cfg(feature = "sqlite")]
const SQLITE_INDEXES: &str = "SELECT i.name, i.tbl_name, SUM(d.pgsize) \
     FROM sqlite_schema i JOIN dbstat d ON d.name = i.name WHERE i.type = 'index' \
     GROUP BY i.name, i.tbl_name ORDER BY 3 DESC LIMIT 200";

/// What one database takes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Detail {
    /// The total, as [`super::DatabaseUsage::bytes`]. On PostgreSQL and SQLite it holds more
    /// than data and indexes (catalogs, free pages, the write-ahead log).
    pub(crate) bytes: u64,
    pub(crate) tables: u64,
    pub(crate) data_bytes: Option<u64>,
    pub(crate) index_bytes: Option<u64>,
    /// An estimate on every engine that gives one.
    pub(crate) rows: Option<u64>,
}

/// One table. `index_bytes` is all its indexes together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TableSize {
    pub(crate) name: String,
    pub(crate) bytes: Option<u64>,
    pub(crate) index_bytes: Option<u64>,
    pub(crate) rows: Option<u64>,
}

/// One index.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(any(feature = "postgres", feature = "sqlite")), allow(dead_code))]
pub(crate) struct IndexSize {
    pub(crate) name: String,
    pub(crate) table: String,
    pub(crate) bytes: Option<u64>,
}

/// The size of each table and index, largest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Relations {
    pub(crate) tables: Vec<TableSize>,
    /// `None` where the engine does not say.
    pub(crate) indexes: Option<Vec<IndexSize>>,
}

/// A negative number is not a size.
fn count(value: Option<i64>) -> Option<u64> {
    value.and_then(|n| u64::try_from(n).ok())
}

type Split = (Option<i64>, Option<i64>, Option<i64>);
type Each = (String, Option<i64>, Option<i64>, Option<i64>);

async fn split(conn: &Connection, sql: &'static str) -> Option<Split> {
    let rows = conn.query(sql).use_write_connection().select_as::<Split>();
    rows.await.ok()?.into_iter().next()
}

async fn each(conn: &Connection, sql: &'static str) -> laravel::Result<Vec<TableSize>> {
    let rows = conn.query(sql).use_write_connection().select_as::<Each>();
    Ok(rows
        .await?
        .into_iter()
        .map(|(name, bytes, index_bytes, rows)| TableSize {
            name,
            bytes: count(bytes),
            index_bytes: count(index_bytes),
            rows: count(rows),
        })
        .collect())
}

#[cfg(any(feature = "postgres", feature = "sqlite"))]
async fn indexes(conn: &Connection, sql: &'static str) -> laravel::Result<Vec<IndexSize>> {
    let rows = conn
        .query(sql)
        .use_write_connection()
        .select_as::<(String, String, Option<i64>)>();
    Ok(rows
        .await?
        .into_iter()
        .map(|(name, table, bytes)| IndexSize {
            name,
            table,
            bytes: count(bytes),
        })
        .collect())
}

impl EngineMeter {
    /// A second, short-lived connection to the tenant's database, with its engine.
    async fn open(&self, id: &TenantId, db: &TenantDatabase) -> Option<(TenantEngine, Connection)> {
        let engine = self.engines.as_ref()?.resolve(db).ok()?;
        let tenant = Tenant {
            id: id.clone(),
            status: TenantStatus::Active,
            database: db.clone(),
        };
        engine.ready(id, &db.name).await;
        let config = engine.connection_config(&self.settings, &tenant, 1).ok()?;
        let conn = db::manager().connect(metered(config, CONSOLE)).ok()?;
        Some((engine.clone(), conn))
    }

    /// The total and the table count, as `tenant:usage` measures them.
    pub(crate) async fn total(&self, id: &TenantId, db: &TenantDatabase) -> Result<Detail, String> {
        let usage = self.run(id, db, CONSOLE).await?;
        Ok(Detail {
            bytes: usage.bytes,
            tables: usage.tables,
            ..Detail::default()
        })
    }

    /// Adds the parts to `detail` when the engine tells them within `limit`. The total stands
    /// whatever happens here, so call this outside the limit of [`total`](Self::total).
    pub(crate) async fn split(
        &self,
        id: &TenantId,
        db: &TenantDatabase,
        detail: &mut Detail,
        limit: Duration,
    ) {
        let Some((engine, conn)) = self.open(id, db).await else {
            return;
        };
        let sql = match engine {
            TenantEngine::MySql | TenantEngine::MariaDb => MYSQL_SPLIT,
            #[cfg(feature = "postgres")]
            TenantEngine::Postgres(_) => PG_SPLIT,
            #[cfg(feature = "sqlite")]
            TenantEngine::Sqlite(_) => SQLITE_SPLIT,
        };
        let parts = laravel::task::timeout(limit, split(&conn, sql)).await;
        let Ok(parts) = parts else {
            // Not `close`: that could wait for the statement that was just given up on.
            conn.disconnect();
            return;
        };
        conn.close().await;
        if let Some((data, index, rows)) = parts {
            detail.data_bytes = count(data);
            detail.index_bytes = count(index);
            detail.rows = count(rows);
        }
    }

    /// Each table and index. The error text holds no password.
    pub(crate) async fn relations(
        &self,
        id: &TenantId,
        db: &TenantDatabase,
    ) -> Result<Relations, String> {
        let (engine, conn) = self
            .open(id, db)
            .await
            .ok_or_else(|| "the database cannot be opened".to_owned())?;
        let found = async {
            Ok::<_, laravel::Error>(match engine {
                TenantEngine::MySql | TenantEngine::MariaDb => Relations {
                    tables: each(&conn, MYSQL_EACH).await?,
                    indexes: None,
                },
                #[cfg(feature = "postgres")]
                TenantEngine::Postgres(_) => Relations {
                    tables: each(&conn, PG_EACH).await?,
                    indexes: Some(indexes(&conn, PG_INDEXES).await?),
                },
                #[cfg(feature = "sqlite")]
                TenantEngine::Sqlite(_) => Relations {
                    tables: each(&conn, SQLITE_EACH).await?,
                    indexes: Some(indexes(&conn, SQLITE_INDEXES).await?),
                },
            })
        }
        .await;
        conn.close().await;
        found.map_err(|error| redacted(&error, db))
    }
}
