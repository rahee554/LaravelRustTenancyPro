use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("repair_jobs", define).await
}

fn define(table: &mut Blueprint) {
    table.id();
    table.big_integer("customer_id");
    table.string("device");
}
