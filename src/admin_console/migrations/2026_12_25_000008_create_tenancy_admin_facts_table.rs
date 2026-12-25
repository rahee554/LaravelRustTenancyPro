use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// What the last inspection found about each tenant's database, so the tenant list never opens
/// a tenant database.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_admin_facts", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("tenant_id").length(64).primary();
    table.string("engine").length(16);
    table.big_integer("size_bytes").nullable();
    table.integer("tables").nullable();
    table.integer("pending").nullable();
    table.string("problem").length(500).nullable();
    table.big_integer("checked_at");
}
