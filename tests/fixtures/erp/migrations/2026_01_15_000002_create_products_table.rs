use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("products", define).await
}

fn define(table: &mut Blueprint) {
    table.id();
    table.string("name");
    table.big_integer("unit_id");
}
