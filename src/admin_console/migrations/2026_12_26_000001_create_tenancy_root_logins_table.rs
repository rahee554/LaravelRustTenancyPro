use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// The database administrators' logins, encrypted as a whole (`src/root_login.rs`).
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_root_logins", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("family").length(16).primary();
    table.text("payload");
    table.string("updated_by").length(64);
    table.big_integer("updated_at");
}
