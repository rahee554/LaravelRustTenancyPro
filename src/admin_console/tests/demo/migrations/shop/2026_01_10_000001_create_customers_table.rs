use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("customers", define).await
}

fn define(table: &mut Blueprint) {
    table.id();
    table.string("name").length(120);
    table.string("email").length(190).unique();
}
