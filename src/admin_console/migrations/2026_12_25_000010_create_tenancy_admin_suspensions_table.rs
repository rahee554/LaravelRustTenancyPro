use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Why a tenant was suspended from the console, and whether its visitors are told.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenancy_admin_suspensions", define)
        .await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("tenant_id").length(80).primary();
    table.string("reason").length(500);
    table.boolean("show_visitors");
    table.string("actor").length(64);
    table.big_integer("created_at");
}
