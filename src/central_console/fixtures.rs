//! The tables the console's probes write to, inside a tenant's own database.
//!
//! The console writes to a tenant database only when the developer asks for it with
//! [`ConsoleOptions::with_probe_tables`](super::ConsoleOptions::with_probe_tables). Without it the
//! squares that need a table say so instead of running. Every table name starts with
//! [`TABLE_PREFIX`], so the tables are easy to recognise and to drop.

use laravel::db::{self, AssertSqlSafe};

use super::directory::ConsoleEngine;
use crate::backend::BoxFuture;
use crate::tenant::TenantId;

/// Every probe table starts with this.
pub const TABLE_PREFIX: &str = "tenancy_pro_console_";

/// Names the tenant a database belongs to, so a probe can ask the database itself.
pub(super) const OWNER: &str = "tenancy_pro_console_owner";
/// Marker rows of the isolation checks.
pub(super) const CANARIES: &str = "tenancy_pro_console_canaries";
/// Rows of the load, page and comparison tests.
pub(super) const LOAD: &str = "tenancy_pro_console_load";
/// Rows written by the seeding probe's seeder.
pub(super) const SEEDED: &str = "tenancy_pro_console_seeded";
/// The settings probe's values.
pub(super) const SETTINGS: &str = "tenancy_pro_console_settings";

/// Rows kept per table after a run, so repeated tests do not grow a tenant's database.
const KEEP_ROWS: i64 = 2000;

/// Why a square that needs a probe table did not run.
pub(super) const NOT_ASKED: &str = "this test writes to the tenant's database, and the application did not allow it: add `.with_probe_tables()` to the console options";

/// Prepares a tenant's database for the probes. Runs inside the tenant's scope, once per tenant and
/// server start. [`ProbeTables`] is the crate's own; implement this only to create the same tables
/// another way.
pub trait ConsoleFixtures: Send + Sync + 'static {
    /// Makes sure the probe tables exist in the database of `tenant`, which is the default
    /// connection while this runs.
    fn prepare<'a>(&'a self, tenant: &'a TenantId) -> BoxFuture<'a, laravel::Result<()>>;
}

/// Creates the probe tables, and nothing else, when a probe first needs them.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProbeTables;

/// `CREATE TABLE` statements for one engine. The engines differ only in the key and text types.
fn statements(engine: ConsoleEngine) -> Vec<String> {
    let (id, short, long) = match engine {
        ConsoleEngine::Sqlite => ("INTEGER PRIMARY KEY AUTOINCREMENT", "TEXT", "TEXT"),
        ConsoleEngine::MySql => ("BIGINT AUTO_INCREMENT PRIMARY KEY", "VARCHAR(191)", "TEXT"),
        ConsoleEngine::Postgres => ("BIGSERIAL PRIMARY KEY", "TEXT", "TEXT"),
    };
    let token_index = match engine {
        ConsoleEngine::MySql => format!(", INDEX {CANARIES}_token (token)"),
        _ => String::new(),
    };
    let mut out = vec![
        format!(
            "CREATE TABLE IF NOT EXISTS {OWNER} (name {short} NOT NULL PRIMARY KEY, value {short} NOT NULL)"
        ),
        format!(
            "CREATE TABLE IF NOT EXISTS {CANARIES} (id {id}, tenant_id {short} NOT NULL, token {short} NOT NULL, created_at {short} NOT NULL{token_index})"
        ),
        format!(
            "CREATE TABLE IF NOT EXISTS {LOAD} (id {id}, tenant_id {short} NOT NULL, payload {long} NOT NULL)"
        ),
        format!(
            "CREATE TABLE IF NOT EXISTS {SEEDED} (id {id}, tenant_id {short} NOT NULL, module {short} NOT NULL, connection_name {short} NOT NULL)"
        ),
        format!(
            "CREATE TABLE IF NOT EXISTS {SETTINGS} (tenant_id {short} NOT NULL, name {short} NOT NULL, value {long} NOT NULL, PRIMARY KEY (tenant_id, name))"
        ),
    ];
    if engine != ConsoleEngine::MySql {
        out.push(format!(
            "CREATE INDEX IF NOT EXISTS {CANARIES}_token ON {CANARIES} (token)"
        ));
    }
    out
}

impl ConsoleFixtures for ProbeTables {
    fn prepare<'a>(&'a self, tenant: &'a TenantId) -> BoxFuture<'a, laravel::Result<()>> {
        Box::pin(async move {
            let conn = db::default_connection()?;
            for sql in statements(ConsoleEngine::of(conn.driver())) {
                // Fixed table names and types; nothing from a request.
                conn.query(AssertSqlSafe(sql)).statement().await?;
            }
            // Written once and never changed: a database shared by two tenants keeps the first
            // one's name, and the second tenant's checks then fail.
            if owner().await?.is_none() {
                let id = tenant.as_str();
                db::query!(
                    conn,
                    "INSERT INTO tenancy_pro_console_owner (name, value) VALUES ('tenant', {id})"
                )
                .statement()
                .await?;
            }
            Ok(())
        })
    }
}

/// The tenant this database says it belongs to, or `None` when nothing was written yet.
pub(super) async fn owner() -> laravel::Result<Option<String>> {
    db::query!("SELECT value FROM tenancy_pro_console_owner WHERE name = 'tenant'")
        .scalar::<String>()
        .await
}

/// Keeps the newest rows of a probe table. Two statements, because MySQL refuses a subquery on the
/// table being deleted from. `table` is always one of the constants above.
pub(super) async fn trim(table: &'static str) -> laravel::Result<()> {
    let conn = db::default_connection()?;
    let newest = conn
        .query(AssertSqlSafe(format!(
            "SELECT COALESCE(MAX(id), 0) FROM {table}"
        )))
        .scalar::<i64>()
        .await?
        .unwrap_or(0);
    let cutoff = newest - KEEP_ROWS;
    if cutoff > 0 {
        conn.query(AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE id <= {cutoff}"
        )))
        .delete()
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_table_carries_the_prefix_and_nothing_is_dropped() {
        for engine in [
            ConsoleEngine::Sqlite,
            ConsoleEngine::MySql,
            ConsoleEngine::Postgres,
        ] {
            for sql in statements(engine) {
                assert!(sql.starts_with("CREATE "), "{sql}");
                assert!(sql.contains("IF NOT EXISTS"), "{sql}");
                assert!(sql.contains(TABLE_PREFIX), "{sql}");
            }
        }
    }
}
