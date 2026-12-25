use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Central `database_servers` table (PARITY-SERVERS-001): the servers an operator added. It holds
/// no password: `password_env` names the environment variable that does. `fingerprint` is `NULL`
/// until the server is trusted.
///
/// Built with the framework's schema builder, so it runs on MySQL, MariaDB, PostgreSQL and SQLite.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("database_servers", define).await
}

/// The blueprint, kept apart from `migrate` so the tests can render it for each dialect.
fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");

    table.string("name").length(32).primary();
    table.string("engine").length(16);
    table.string("address");
    table.string("username").length(128);
    table.string("password_env").length(128);
    table.string("ca_file").length(1024);
    table.string("fingerprint").length(80).nullable();
    table.string("seal").length(64).nullable();
    table.timestamp("trusted_at").nullable().precision(0);
    table.timestamp("created_at").nullable().precision(0);
    table.timestamp("updated_at").nullable().precision(0);

    table
        .unique("address")
        .name("database_servers_address_unique");
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::define;
    use crate::migrations::render;

    #[test]
    fn renders_for_mysql_and_sqlite_and_holds_no_password() {
        let sqlite = render::sqlite("database_servers", define);
        assert!(!sqlite.contains("utf8mb4"), "{sqlite}");
        assert!(
            sqlite.contains("database_servers_address_unique"),
            "{sqlite}"
        );
        let mysql = render::mysql("database_servers", define);
        assert!(mysql.contains("`password_env` varchar(128)"), "{mysql}");
        assert!(!mysql.contains("`password` "), "{mysql}");
    }
}
