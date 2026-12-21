use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE TABLE canary (id INT PRIMARY KEY, note VARCHAR(64) NOT NULL)")
        .statement()
        .await?;
    Ok(())
}
