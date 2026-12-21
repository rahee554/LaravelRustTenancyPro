use laravel::db::Transaction;

/// Central `tenants` table, matching the PHP package (docs/PHP_ANALYSIS.md section 2).
///
/// The profile columns (`data`, `settings`, `pwa_config`, `seo_config`, the homepage, PWA and SEO
/// flags, `last_accessed_at`) are part of this create statement. The project is pre-release, so
/// they are not added by a later migration.
///
/// `status` defaults to `inactive` (security review L7): a row inserted by hand or by other code
/// is not served until an operator activates it.
///
/// Where each tenant's data lives (ADR-0005, ADR-0006):
/// - `database_mode` is `default` or `dedicated`. It is nullable on purpose: a row without a mode is
///   refused when loaded (ADR-0006 R1), never guessed.
/// - `db_host`, `db_port`, `db_username` and `db_password` override the application's default
///   server for this tenant. All are optional. `db_password` is stored readable, as the accepted
///   risk in ADR-0004 section 7 says; the operator restricts access to this table and its backups.
/// - `db_user_host` is the host part of the per-tenant database account `tenant:create` made
///   (security review M2). `tenant:drop` removes exactly that account. It stays `NULL` for an
///   operator-supplied user, which is never dropped.
/// - `provisioning` is set by `tenant:create` while it works and cleared when it finishes
///   (ADR-0008), so an interrupted create is resumed and never reported as a duplicate.
///
/// These columns are part of this create statement, not later `ALTER`s, because the project is
/// local and pre-release: no database has applied this migration, so it is edited in place.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.query(CREATE_TENANTS).statement().await?;

    Ok(())
}

const CREATE_TENANTS: &str = "CREATE TABLE tenants (\
            id VARCHAR(255) NOT NULL, \
            `data` JSON NULL, \
            name VARCHAR(255) NULL, \
            `database` VARCHAR(255) NULL, \
            database_mode VARCHAR(16) NULL, \
            db_host VARCHAR(255) NULL, \
            db_port SMALLINT UNSIGNED NULL, \
            db_username VARCHAR(64) NULL, \
            db_password VARCHAR(255) NULL, \
            db_user_host VARCHAR(255) NULL, \
            provisioning BOOLEAN NOT NULL DEFAULT FALSE, \
            status ENUM('active', 'inactive', 'suspended', 'blocked') NOT NULL DEFAULT 'inactive', \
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
        ) DEFAULT CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci";

#[cfg(test)]
mod tests {
    use super::CREATE_TENANTS;

    /// Security review L7: a row inserted without a status is inactive, never served.
    #[test]
    fn status_defaults_to_inactive() {
        assert!(CREATE_TENANTS.contains("NOT NULL DEFAULT 'inactive', settings"));
        let active_default = format!("DEFAULT '{}'", "active");
        assert!(!CREATE_TENANTS.contains(&active_default));
    }
}
