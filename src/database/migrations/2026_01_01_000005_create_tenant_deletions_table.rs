use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Central `tenant_deletions` table (OPS-002): the purge time `tenant:schedule-drop` records, one row
/// per scheduled tenant. `purge_after` is in seconds since the Unix epoch. Deleting a tenant deletes
/// its row, so a tenant made later under the same id is never due because of an old schedule.
///
/// Built with the framework's schema builder, so it runs on MySQL, MariaDB, PostgreSQL and SQLite.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenant_deletions", define).await
}

/// The blueprint, kept apart from `migrate` so the tests can render it for each dialect.
fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");

    table.string("tenant_id").primary();
    table.big_integer("purge_after");

    table.index("purge_after").name("tenant_deletions_purge_after_index");
    table
        .foreign("tenant_id")
        .references("tenants", "id")
        .name("tenant_deletions_tenant_id_foreign")
        .cascade_on_update()
        .cascade_on_delete();
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::define;
    use crate::migrations::render;

    #[test]
    fn renders_for_mysql_and_sqlite() {
        let sqlite = render::sqlite("tenant_deletions", define);
        assert!(!sqlite.contains("utf8mb4"), "{sqlite}");
        assert!(sqlite.contains("on delete cascade"), "{sqlite}");
        let mysql = render::mysql("tenant_deletions", define);
        assert!(mysql.contains("`purge_after` bigint not null"), "{mysql}");
        assert!(mysql.contains("on delete cascade"), "{mysql}");
    }
}
