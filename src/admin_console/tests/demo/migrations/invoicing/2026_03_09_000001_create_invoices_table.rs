use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("invoices", define).await
}

fn define(table: &mut Blueprint) {
    table.id();
    table.big_integer("customer_id");
    table.big_integer("total");
    table.string("state").length(20);
}
