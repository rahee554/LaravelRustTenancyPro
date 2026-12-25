use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Why a tenant's deletion was scheduled in the console, and by whom.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_admin_deletions", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("tenant_id").length(80).primary();
    table.string("reason").length(500);
    table.string("actor").length(64);
    table.big_integer("purge_after");
    table.big_integer("created_at");
}
