//! Central and tenant migrations as two separate lists (D-005 to D-007), run by a tiny runner
//! that records each one in a `migrations` table on its own database.
//!
//! The package's own central migrations are written for MySQL, so this SQLite example keeps its
//! schema here instead of calling `laravel::db::migrate`, which would also run them.

use laravel::db::Connection;
use laravel::db::{self, Transaction};

/// One migration: a name and one SQL statement.
pub struct Migration {
    name: &'static str,
    sql: &'static str,
}

/// Central database: the tenant and domain registry.
pub const CENTRAL: &[Migration] = &[
    Migration {
        name: "2026_01_01_000001_create_tenants_table",
        sql: "CREATE TABLE tenants (id TEXT PRIMARY KEY, status TEXT NOT NULL, db_name TEXT NOT NULL)",
    },
    Migration {
        name: "2026_01_01_000002_create_domains_table",
        sql: "CREATE TABLE domains (domain TEXT PRIMARY KEY, tenant_id TEXT NOT NULL REFERENCES tenants (id))",
    },
];

/// Every tenant database: the tenant's own data.
pub const TENANT: &[Migration] = &[Migration {
    name: "2026_01_01_000001_create_settings_table",
    sql: "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
}];

async fn run_one(tx: &mut Transaction<'_>, migration: &Migration, batch: i64) -> laravel::Result<()> {
    tx.query(migration.sql).statement().await?;
    let name = migration.name.to_owned();
    db::query!(tx, "INSERT INTO migrations (migration, batch) VALUES ({name}, {batch})")
        .statement()
        .await?;
    Ok(())
}

/// Runs the pending migrations of `set` on `conn` in one batch, and returns the names that ran.
pub async fn migrate(conn: &Connection, set: &[Migration]) -> laravel::Result<Vec<&'static str>> {
    db::query!(
        conn,
        "CREATE TABLE IF NOT EXISTS migrations (id INTEGER PRIMARY KEY AUTOINCREMENT, migration TEXT NOT NULL, batch INTEGER NOT NULL)"
    )
    .statement()
    .await?;
    let rows = db::query!(conn, "SELECT migration FROM migrations").select().await?;
    let done = rows
        .iter()
        .map(|row| row.try_get::<String>("migration"))
        .collect::<Result<Vec<_>, _>>()?;
    let batch = db::query!(conn, "SELECT COALESCE(MAX(batch), 0) + 1 FROM migrations")
        .scalar::<i64>()
        .await?;
    let batch = batch.unwrap_or(1);
    let mut ran = Vec::new();
    for migration in set.iter().filter(|m| !done.iter().any(|d| d == m.name)) {
        conn.transaction(async |tx| run_one(tx, migration, batch).await).await?;
        ran.push(migration.name);
    }
    Ok(ran)
}
