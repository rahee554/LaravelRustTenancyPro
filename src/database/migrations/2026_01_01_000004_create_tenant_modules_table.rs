use laravel::db::Transaction;

/// Central `tenant_modules` table (plan/DECISIONS.md D-003). One row per enabled module; core is
/// implicit and not stored. Deleting a tenant deletes its rows. `module_key` follows the catalog
/// key format (at most 64 characters). Disabling removes the row and never drops module data.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(
        "CREATE TABLE tenant_modules (\
            tenant_id VARCHAR(255) NOT NULL, \
            module_key VARCHAR(64) NOT NULL, \
            enabled_at TIMESTAMP NULL, \
            enabled_by VARCHAR(255) NULL, \
            PRIMARY KEY (tenant_id, module_key), \
            CONSTRAINT tenant_modules_tenant_id_foreign FOREIGN KEY (tenant_id) \
                REFERENCES tenants (id) ON UPDATE CASCADE ON DELETE CASCADE\
        ) DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
    )
    .statement()
    .await?;

    Ok(())
}
