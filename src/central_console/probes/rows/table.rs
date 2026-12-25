//! The table of the row work. It is made for a run and removed after it, and nothing else uses it.

use std::time::{Duration, Instant};

use laravel::db::{self, AssertSqlSafe};

use crate::central_console::directory::ConsoleEngine;

/// Starts with the console's prefix, like every table it makes.
pub(super) const TABLE: &str = "tenancy_pro_console_rows";

/// Customers the rows belong to, so that a list has more rows to choose from than it shows.
pub(super) const CUSTOMERS: u64 = 500;

/// Rows of one insert statement, and how long one request adds rows.
const BATCH: usize = 2_000;
const FILLING: Duration = Duration::from_secs(12);

fn statements(engine: ConsoleEngine) -> Vec<String> {
    let (id, short) = match engine {
        ConsoleEngine::Sqlite => ("INTEGER PRIMARY KEY AUTOINCREMENT", "TEXT"),
        ConsoleEngine::MySql => ("BIGINT AUTO_INCREMENT PRIMARY KEY", "VARCHAR(191)"),
        ConsoleEngine::Postgres => ("BIGSERIAL PRIMARY KEY", "TEXT"),
    };
    let columns = format!(
        "id {id}, tenant_id {short} NOT NULL, customer BIGINT NOT NULL, total BIGINT NOT NULL, note {short} NOT NULL"
    );
    let index = format!("{TABLE}_customer");
    if engine == ConsoleEngine::MySql {
        return vec![format!(
            "CREATE TABLE IF NOT EXISTS {TABLE} ({columns}, INDEX {index} (customer, id))"
        )];
    }
    vec![
        format!("CREATE TABLE IF NOT EXISTS {TABLE} ({columns})"),
        format!("CREATE INDEX IF NOT EXISTS {index} ON {TABLE} (customer, id)"),
    ]
}

pub(super) async fn create() -> laravel::Result<()> {
    let conn = db::default_connection()?;
    for sql in statements(ConsoleEngine::of(conn.driver())) {
        conn.query(AssertSqlSafe(sql)).statement().await?;
    }
    Ok(())
}

pub(super) async fn remove() -> laravel::Result<()> {
    let conn = db::default_connection()?;
    conn.query(AssertSqlSafe(format!("DROP TABLE IF EXISTS {TABLE}")))
        .statement()
        .await?;
    Ok(())
}

pub(super) async fn count() -> laravel::Result<i64> {
    let rows = db::query!("SELECT COUNT(*) FROM tenancy_pro_console_rows")
        .scalar::<i64>()
        .await?;
    Ok(rows.unwrap_or(0))
}

/// One statement that adds `count` rows. `id` is a tenant id, which holds no quote; the rest are
/// numbers and fixed text.
fn insert(id: &str, from: usize, count: usize) -> String {
    let rows: Vec<String> = (from..from + count)
        .map(|i| {
            format!(
                "('{id}',{},{},'order {i} of a console test')",
                i as u64 % CUSTOMERS,
                i % 1000
            )
        })
        .collect();
    format!(
        "INSERT INTO {TABLE} (tenant_id, customer, total, note) VALUES {}",
        rows.join(",")
    )
}

/// Adds rows until there are `wanted`, or the time of one request is up. Returns how many there
/// are.
pub(super) async fn fill(id: &str, wanted: usize) -> laravel::Result<usize> {
    let conn = db::default_connection()?;
    let started = Instant::now();
    let mut rows = usize::try_from(count().await?).unwrap_or(0);
    while rows < wanted && started.elapsed() < FILLING {
        let more = BATCH.min(wanted - rows);
        conn.query(AssertSqlSafe(insert(id, rows, more)))
            .statement()
            .await?;
        rows += more;
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::central_console::fixtures::TABLE_PREFIX;

    #[test]
    fn the_table_is_the_consoles_own_and_has_an_index_on_the_listed_column() {
        assert!(TABLE.starts_with(TABLE_PREFIX));
        for engine in [
            ConsoleEngine::Sqlite,
            ConsoleEngine::MySql,
            ConsoleEngine::Postgres,
        ] {
            let sql = statements(engine).join("; ");
            assert!(
                sql.contains("IF NOT EXISTS") && sql.contains("(customer, id)"),
                "{sql}"
            );
        }
    }

    #[test]
    fn a_batch_has_as_many_rows_as_asked() {
        assert_eq!(insert("tenant1", 5, 3).matches("('tenant1',").count(), 3);
    }
}
