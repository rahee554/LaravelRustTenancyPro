use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// One-time sign-in links to tenants. A row keeps a password hash of the secret half, never a
/// value that signs in. A used row stays: it is the record of who acted as whom, and until when.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenancy_sign_ins", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_bin");

    table.string("selector").length(24).primary();
    table.string("verifier_hash").length(255);
    table.string("purpose").length(16);
    table.string("tenant_id").length(64);
    table.string("tenant_identity").length(64).nullable();
    table.string("user_id").length(191);
    table.string("guard").length(32);
    table.text("redirect_path");
    table.string("started_by").length(191);
    table.big_integer("issued_at");
    table.big_integer("expires_at");
    table.big_integer("consumed_at").nullable();
    table.big_integer("session_ends_at").nullable();
    table.big_integer("ended_at").nullable();
    table.string("ended_by").length(191).nullable();

    table
        .index("tenant_id")
        .name("tenancy_sign_ins_tenant_id_index");
    table
        .index("expires_at")
        .name("tenancy_sign_ins_expires_at_index");
}
