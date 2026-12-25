use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("bookings", define).await
}

fn define(table: &mut Blueprint) {
    table.id();
    table.big_integer("service_id");
    table.big_integer("starts_at");
}
