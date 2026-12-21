use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Central seed ledger (plan/DECISIONS.md D-005, D-007): one row per module whose seeders already
/// ran for a tenant, so enabling a module a second time does not reseed. Deleting a tenant deletes
/// its rows. The numbering gap between `000002` and `000004` was reserved for this table.
///
/// Built with the framework's schema builder, so it runs on MySQL, MariaDB, PostgreSQL and SQLite.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenant_seed_ledger", define).await
}

/// The blueprint, kept apart from `migrate` so the tests can render it for each dialect.
fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");

    table.string("tenant_id");
    table.string("module_key").length(64);
    table.timestamp("seeded_at").nullable().precision(0);

    table.primary(["tenant_id", "module_key"]);
    table
        .foreign("tenant_id")
        .references("tenants", "id")
        .name("tenant_seed_ledger_tenant_id_foreign")
        .cascade_on_update()
        .cascade_on_delete();
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::define;
    use crate::migrations::render;

    #[test]
    fn renders_for_mysql_and_sqlite() {
        let sqlite = render::sqlite("tenant_seed_ledger", define);
        assert!(!sqlite.contains("utf8mb4"), "{sqlite}");
        assert!(sqlite.contains("primary key (`tenant_id`, `module_key`)"), "{sqlite}");
        let mysql = render::mysql("tenant_seed_ledger", define);
        assert!(mysql.contains("on delete cascade"), "{mysql}");
    }
}
