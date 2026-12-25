use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("invoice_lines", define).await
}

fn define(table: &mut Blueprint) {
    table.id();
    table.big_integer("invoice_id");
    table.big_integer("product_id");
    table.big_integer("quantity");
}
