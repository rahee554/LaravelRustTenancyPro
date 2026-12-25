use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// The targets of a run. `active_key` is unique and nullable: one running item per tenant across
/// all servers.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_admin_job_items", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("job_id").length(26);
    table.integer("position");
    table.string("target").length(80);
    table.string("active_key").length(80).nullable();
    table.string("status").length(16);
    table.string("message").length(500);
    table.big_integer("started_at").nullable();
    table.big_integer("finished_at").nullable();

    table.primary(["job_id", "position"]);
    table
        .unique("active_key")
        .name("tenancy_admin_job_items_active_key_unique");
}
