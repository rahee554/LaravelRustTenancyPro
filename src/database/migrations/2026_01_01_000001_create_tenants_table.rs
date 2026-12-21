use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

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
///
/// The table is built with the framework's schema builder, so the same migration runs on a MySQL,
/// MariaDB, PostgreSQL or SQLite central connection. On MySQL `status` is an `enum`; elsewhere it is
/// a `varchar` with a check constraint, and the `inactive` default is the same. `charset` and
/// `collation` apply to MySQL and MariaDB only.
///
/// The same migration creates `tenancy_maintenance` (see [`define_maintenance`]), for the same
/// pre-release reason: it is edited in place rather than added as a new migration.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenants", define).await?;
    tx.schema()
        .create("tenancy_maintenance", define_maintenance)
        .await
}

/// Central `tenancy_maintenance` table (`crate::maintenance`): one row per scope in maintenance.
/// `scope` is `tenant:<id>`, `all` or `central` (a tenant id is at most 64 characters). No foreign
/// key: `all` and `central` name no tenant, and a row left by a dropped tenant is harmless and can
/// be removed with `tenant:maintenance off <id>`. `message` is the 503 body (`NULL` for the default
/// text); `retry_after` and `started_at` are seconds (`started_at` since the Unix epoch), stored as
/// signed integers every dialect has.
fn define_maintenance(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");

    table.string("scope").length(80).primary();
    table.text("message").nullable();
    table.big_integer("retry_after").nullable();
    table.big_integer("started_at");
}

/// The `tenants` blueprint, kept apart from `migrate` so the tests can render it for each dialect.
fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");

    table.string("id").primary();
    table.json("data").nullable();
    table.string("name").nullable();
    table.string("database").nullable();
    table.string("database_mode").length(16).nullable();
    table.string("db_host").nullable();
    table.small_integer("db_port").unsigned().nullable();
    table.string("db_username").length(64).nullable();
    table.string("db_password").nullable();
    table.string("db_user_host").nullable();
    table.boolean("provisioning").default(false);
    table
        .enumeration("status", ["active", "inactive", "suspended", "blocked"])
        .default("inactive");
    table.json("settings").nullable();
    table.json("pwa_config").nullable();
    table.json("seo_config").nullable();
    table.boolean("has_homepage").default(false);
    table.boolean("pwa_enabled").default(false);
    table.boolean("seo_enabled").default(false);
    table.timestamp("last_accessed_at").nullable().precision(0);
    table.timestamp("created_at").nullable().precision(0);
    table.timestamp("updated_at").nullable().precision(0);

    table.unique("database").name("tenants_database_unique");
    table.index("status").name("tenants_status_index");
    table.index("last_accessed_at").name("tenants_last_accessed_at_index");
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::{define, define_maintenance};
    use crate::migrations::render;

    /// The maintenance table keys on the scope and keeps every column portable.
    #[test]
    fn maintenance_table_renders_for_mysql_and_sqlite() {
        let sqlite = render::sqlite("tenancy_maintenance", define_maintenance);
        assert!(sqlite.contains("`scope`"), "{sqlite}");
        assert!(sqlite.to_lowercase().contains("primary key"), "{sqlite}");
        assert!(!sqlite.contains("utf8mb4"), "{sqlite}");
        let mysql = render::mysql("tenancy_maintenance", define_maintenance);
        assert!(mysql.contains("`started_at` bigint not null"), "{mysql}");
        assert!(mysql.contains("`retry_after` bigint null"), "{mysql}");
    }

    /// Security review L7: a row inserted without a status is inactive, never served. Checked on
    /// both dialects. MySQL renders the default as a hex literal (`X'696e616374697665'` is
    /// `inactive`); SQLite renders the text.
    #[test]
    fn status_defaults_to_inactive() {
        let mysql = render::mysql("tenants", define);
        assert!(mysql.contains("default _utf8mb4 X'696e616374697665', `settings`"), "{mysql}");
        let sqlite = render::sqlite("tenants", define);
        assert!(sqlite.contains("default 'inactive'"), "{sqlite}");
        assert!(!sqlite.contains("default 'active'"), "{sqlite}");
    }

    /// MySQL keeps a real `enum` and the character set; SQLite gets a `varchar` with a check and
    /// none of the MySQL-only syntax that made `refresh_database` fail.
    #[test]
    fn renders_for_mysql_and_sqlite() {
        let mysql = render::mysql("tenants", define);
        assert!(mysql.contains("enum('active', 'inactive', 'suspended', 'blocked')"), "{mysql}");
        assert!(mysql.contains("utf8mb4_unicode_ci"), "{mysql}");
        let sqlite = render::sqlite("tenants", define);
        assert!(!sqlite.to_lowercase().contains("enum("), "{sqlite}");
        assert!(!sqlite.contains("utf8mb4"), "{sqlite}");
        assert!(sqlite.contains("check"), "{sqlite}");
        assert!(sqlite.contains("tenants_database_unique"), "{sqlite}");
    }
}
