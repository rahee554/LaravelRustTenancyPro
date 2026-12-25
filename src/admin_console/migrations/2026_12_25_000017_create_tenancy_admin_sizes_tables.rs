use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Database sizes: one row per tenant and day, and the newest state of each tenant, so lists and
/// sorting never open a tenant database.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_admin_sizes", history).await?;
    tx.schema()
        .create("tenancy_admin_size_latest", latest)
        .await
}

fn history(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    // As long as `tenants.id`.
    table.string("tenant_id");
    // Days since 1970, UTC.
    table.big_integer("day");
    table.big_integer("taken_at");
    table.big_integer("total_bytes");
    table.big_integer("data_bytes").nullable();
    table.big_integer("index_bytes").nullable();
    table.big_integer("tables");
    table.big_integer("row_estimate").nullable();

    table.primary(["tenant_id", "day"]);
    table.index("day");
}

fn latest(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("tenant_id").primary();
    // `shared` for a tenant of the shared database, which has no size of its own.
    table.string("engine").length(16).nullable();
    table.big_integer("tried_at");
    table.string("problem").length(200).nullable();
    table.big_integer("taken_at").nullable();
    table.big_integer("total_bytes").nullable();
    table.big_integer("data_bytes").nullable();
    table.big_integer("index_bytes").nullable();
    table.big_integer("tables").nullable();
    table.big_integer("row_estimate").nullable();
    table.big_integer("previous_bytes").nullable();
    table.big_integer("previous_at").nullable();
    table.big_integer("week_bytes").nullable();
    table.big_integer("week_at").nullable();
    table.big_integer("month_bytes").nullable();
    table.big_integer("month_at").nullable();
}
