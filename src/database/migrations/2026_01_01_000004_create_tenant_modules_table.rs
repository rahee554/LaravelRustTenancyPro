use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Central `tenant_modules` table (plan/DECISIONS.md D-003). One row per enabled module; core is
/// implicit and not stored. Deleting a tenant deletes its rows. `module_key` follows the catalog
/// key format (at most 64 characters). Disabling removes the row and never drops module data.
///
/// Built with the framework's schema builder, so it runs on MySQL, MariaDB, PostgreSQL and SQLite.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenant_modules", define).await
}

/// The blueprint, kept apart from `migrate` so the tests can render it for each dialect.
fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");

    table.string("tenant_id");
    table.string("module_key").length(64);
    table.timestamp("enabled_at").nullable().precision(0);
    table.string("enabled_by").nullable();

    table.primary(["tenant_id", "module_key"]);
    table
        .foreign("tenant_id")
        .references("tenants", "id")
        .name("tenant_modules_tenant_id_foreign")
        .cascade_on_update()
        .cascade_on_delete();
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::define;
    use crate::migrations::render;

    #[test]
    fn renders_for_mysql_and_sqlite() {
        let sqlite = render::sqlite("tenant_modules", define);
        assert!(!sqlite.contains("utf8mb4"), "{sqlite}");
        assert!(sqlite.contains("primary key (`tenant_id`, `module_key`)"), "{sqlite}");
        let mysql = render::mysql("tenant_modules", define);
        assert!(mysql.contains("on delete cascade"), "{mysql}");
    }
}
