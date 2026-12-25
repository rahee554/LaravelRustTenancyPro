use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Long runs (ADR-0013 section 11).
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_admin_jobs", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("id").length(26).primary();
    table.string("request_key").length(48);
    table.string("kind").length(24);
    table.string("actor").length(64);
    table.string("status").length(16);
    table.text("options");
    table.boolean("stop_on_failure");
    table.big_integer("cancel_at").nullable();
    table.big_integer("heartbeat_at");
    table.big_integer("created_at");
    table.big_integer("finished_at").nullable();

    table
        .unique("request_key")
        .name("tenancy_admin_jobs_request_key_unique");
}
