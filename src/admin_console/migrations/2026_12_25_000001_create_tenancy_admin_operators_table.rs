use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// The default operator directory (ADR-0013 section 10). Central only, as every console table.
/// Times are Unix seconds. `seal` is a keyed hash of the row under the console's token: a row
/// without the right one is no operator.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_admin_operators", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("name").length(64).primary();
    table.string("role").length(16);
    table.big_integer("disabled_at").nullable();
    table.big_integer("created_at");
    table.string("seal").length(64);
}
