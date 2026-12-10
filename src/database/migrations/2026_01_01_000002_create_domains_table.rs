use laravel::db::Transaction;

/// Central `domains` table. `domain` is unique; deleting a tenant deletes its domains.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(
        "CREATE TABLE domains (\
            id INT UNSIGNED NOT NULL AUTO_INCREMENT, \
            domain VARCHAR(255) NOT NULL, \
            tenant_id VARCHAR(255) NOT NULL, \
            created_at TIMESTAMP NULL, \
            updated_at TIMESTAMP NULL, \
            PRIMARY KEY (id), \
            UNIQUE KEY domains_domain_unique (domain), \
            KEY domains_tenant_id_index (tenant_id), \
            CONSTRAINT domains_tenant_id_foreign FOREIGN KEY (tenant_id) \
                REFERENCES tenants (id) ON UPDATE CASCADE ON DELETE CASCADE\
        ) DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
    )
    .statement()
    .await?;

    Ok(())
}
