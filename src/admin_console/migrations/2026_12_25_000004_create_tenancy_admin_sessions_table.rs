use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Sessions, keyed by the SHA-256 of the session id.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_admin_sessions", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("id_hash").length(64).primary();
    table.string("operator").length(64);
    table.string("csrf").length(48);
    table.big_integer("created_at");
    table.big_integer("last_seen_at");
    table.big_integer("expires_at");
    table.big_integer("code_at");
    table.integer("failed_codes");

    table
        .index("operator")
        .name("tenancy_admin_sessions_operator_index");
}
