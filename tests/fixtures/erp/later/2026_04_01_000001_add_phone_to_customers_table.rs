use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().alter("customers", define).await
}

fn define(table: &mut Blueprint) {
    table.string("phone").nullable();
}
