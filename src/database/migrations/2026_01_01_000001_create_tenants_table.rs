use laravel::db::Transaction;

/// Central `tenants` table, matching the PHP package (docs/PHP_ANALYSIS.md section 2).
///
/// The profile columns (`data`, `settings`, `pwa_config`, `seo_config`, the homepage, PWA and SEO
/// flags, `last_accessed_at`) are part of this create statement. The project is pre-release, so
/// they are not added by a later migration.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(
        "CREATE TABLE tenants (\
            id VARCHAR(255) NOT NULL, \
            `data` JSON NULL, \
            name VARCHAR(255) NULL, \
            `database` VARCHAR(255) NULL, \
            status ENUM('active', 'inactive', 'suspended', 'blocked') NOT NULL DEFAULT 'active', \
            settings JSON NULL, \
            pwa_config JSON NULL, \
            seo_config JSON NULL, \
            has_homepage BOOLEAN NOT NULL DEFAULT FALSE, \
            pwa_enabled BOOLEAN NOT NULL DEFAULT FALSE, \
            seo_enabled BOOLEAN NOT NULL DEFAULT FALSE, \
            last_accessed_at TIMESTAMP NULL, \
            created_at TIMESTAMP NULL, \
            updated_at TIMESTAMP NULL, \
            PRIMARY KEY (id), \
            UNIQUE KEY tenants_database_unique (`database`), \
            KEY tenants_status_index (status), \
            KEY tenants_last_accessed_at_index (last_accessed_at)\
        ) DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci",
    )
    .statement()
    .await?;

    Ok(())
}
