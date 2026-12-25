use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// The audit log (ADR-0013 section 11). The package never changes or deletes a row.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_admin_audit", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.id();
    table.big_integer("at");
    table.string("actor").length(64);
    table.string("ip").length(45);
    table.string("action").length(40);
    table.string("target").length(80);
    table.string("outcome").length(8);
    table.string("job_id").length(26).nullable();
    table.string("detail").length(500);

    table.index("at").name("tenancy_admin_audit_at_index");
    table
        .index("target")
        .name("tenancy_admin_audit_target_index");
}
