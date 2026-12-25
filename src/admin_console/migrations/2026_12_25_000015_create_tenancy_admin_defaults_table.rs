use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// What an owner set for all tenants, such as whether a new tenant's homepage starts on. No
/// column of `tenants` can hold it.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_admin_defaults", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("name").length(80).primary();
    table.string("value").length(190);
    table.string("actor").length(64);
    table.big_integer("updated_at");
}
