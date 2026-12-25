use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Sign-in links. A row keeps a password hash of the verifier, never a value that signs in.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_admin_sign_ins", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("selector").length(24).primary();
    table.string("operator").length(64);
    table.string("verifier_hash").length(255);
    table.integer("attempts");
    table.big_integer("expires_at");
    table.big_integer("used_at").nullable();

    table
        .index("operator")
        .name("tenancy_admin_sign_ins_operator_index");
}
