use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().alter("invoice_lines", define).await
}

fn define(table: &mut Blueprint) {
    table.string("batch_no").nullable();
}
