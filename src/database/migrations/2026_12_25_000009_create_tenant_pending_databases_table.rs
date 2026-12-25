use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Central `tenant_pending_databases` table (`src/pending/`): one row per pre-created database that
/// no tenant has used yet. `claimed_by` is unique, so one tenant id holds at most one. It has no
/// foreign key: a claim is made before the tenant row.
///
/// Built with the framework's schema builder, so it runs on MySQL, MariaDB, PostgreSQL and SQLite.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenant_pending_databases", define).await
}

/// The blueprint, kept apart from `migrate` so the tests can render it for each dialect.
fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");

    table.string("name").primary();
    table.string("state").length(16);
    table.text("migrations");
    table.string("claimed_by").nullable();

    table
        .unique("claimed_by")
        .name("tenant_pending_databases_claimed_by_unique");
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::define;
    use crate::migrations::render;

    #[test]
    fn renders_for_mysql_and_sqlite() {
        let sqlite = render::sqlite("tenant_pending_databases", define);
        assert!(!sqlite.contains("utf8mb4"), "{sqlite}");
        assert!(sqlite.contains("claimed_by_unique"), "{sqlite}");
        let mysql = render::mysql("tenant_pending_databases", define);
        assert!(mysql.contains("`claimed_by`"), "{mysql}");
    }
}
