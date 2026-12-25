use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Central `domains` table. `domain` is unique; deleting a tenant deletes its domains.
///
/// Built with the framework's schema builder, so it runs on MySQL, MariaDB, PostgreSQL and SQLite.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("domains", define).await
}

/// The blueprint, kept apart from `migrate` so the tests can render it for each dialect.
fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");

    table.increments("id");
    table.string("domain");
    table.string("tenant_id");
    // The host a tenant's other domains redirect to (`crate::urls`). At most one row per tenant.
    table.boolean("is_primary").default(false);
    table.timestamp("created_at").nullable().precision(0);
    table.timestamp("updated_at").nullable().precision(0);

    table.unique("domain").name("domains_domain_unique");
    table.index("tenant_id").name("domains_tenant_id_index");
    table
        .foreign("tenant_id")
        .references("tenants", "id")
        .name("domains_tenant_id_foreign")
        .cascade_on_update()
        .cascade_on_delete();
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::define;
    use crate::migrations::render;

    #[test]
    fn renders_for_mysql_and_sqlite() {
        let sqlite = render::sqlite("domains", define);
        assert!(!sqlite.contains("utf8mb4"), "{sqlite}");
        assert!(sqlite.contains("domains_tenant_id_foreign"), "{sqlite}");
        let mysql = render::mysql("domains", define);
        assert!(mysql.contains("utf8mb4_unicode_ci"), "{mysql}");
        assert!(mysql.contains("on delete cascade"), "{mysql}");
    }
}
