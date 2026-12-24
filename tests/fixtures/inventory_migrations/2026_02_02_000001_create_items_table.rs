use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE TABLE items (id INT PRIMARY KEY, name VARCHAR(64) NOT NULL)")
        .statement()
        .await?;
    Ok(())
}
