use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// The central error log: one row per error of one tenant (`tenant_id` empty for central).
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_error_log", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.id();
    table.string("fingerprint").length(64);
    table.string("tenant_id").length(80);
    table.string("kind").length(12);
    table.string("error_type").length(80);
    table.string("message").length(300);
    table.string("place").length(160);
    table.big_integer("first_at");
    table.big_integer("last_at");
    table.big_integer("hits");
    table.big_integer("solved_at").nullable();
    table.string("solved_by").length(64).nullable();

    table
        .unique("fingerprint")
        .name("tenancy_error_log_fingerprint_unique");
    table
        .index("tenant_id")
        .name("tenancy_error_log_tenant_index");
    table.index("last_at").name("tenancy_error_log_last_index");
}
