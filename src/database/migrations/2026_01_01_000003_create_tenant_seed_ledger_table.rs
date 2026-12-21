use laravel::db::Transaction;

/// Central seed ledger (plan/DECISIONS.md D-005, D-007): one row per module whose seeders already
/// ran for a tenant, so enabling a module a second time does not reseed. Deleting a tenant deletes
/// its rows. The numbering gap between `000002` and `000004` was reserved for this table.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(
        "CREATE TABLE tenant_seed_ledger (\
            tenant_id VARCHAR(255) NOT NULL, \
            module_key VARCHAR(64) NOT NULL, \
            seeded_at TIMESTAMP NULL, \
            PRIMARY KEY (tenant_id, module_key), \
            CONSTRAINT tenant_seed_ledger_tenant_id_foreign FOREIGN KEY (tenant_id) \
                REFERENCES tenants (id) ON UPDATE CASCADE ON DELETE CASCADE\
        ) DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
    )
    .statement()
    .await?;

    Ok(())
}
