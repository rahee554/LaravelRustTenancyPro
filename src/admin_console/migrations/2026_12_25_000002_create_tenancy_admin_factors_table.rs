use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// One-time code factors. Apart from the operators, so they also serve an application's own
/// operator directory.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_admin_factors", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("operator").length(64).primary();
    table.text("secret");
    table.big_integer("last_step");
    table.big_integer("created_at");
}
