use laravel::db::Transaction;

/// Left for the page to run, so that there is a pending migration to see.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenancy_pro_demo_notes", |table| {
            table.id();
            table.string("note");
        })
        .await
}
