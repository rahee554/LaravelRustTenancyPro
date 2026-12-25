use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().alter("products", define).await
}

fn define(table: &mut Blueprint) {
    table.date("expires_on").nullable();
}
