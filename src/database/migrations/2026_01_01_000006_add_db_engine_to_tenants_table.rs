use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Adds `tenants.db_engine` (ADR-0012): the engine a tenant's database is on, one of `mysql`,
/// `mariadb`, `pgsql` and `sqlite`. `NULL` means the application's default engine, so every row
/// that exists keeps its meaning. Any other value is refused when the row is read.
///
/// It is a migration of its own, not an edit of `000001`, so a central database that already ran that
/// one gets the column too. Run it before the new version of the application starts: the crate
/// selects the column.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().alter("tenants", define).await
}

/// The blueprint, kept apart from `migrate` so the tests can render it for each dialect.
fn define(table: &mut Blueprint) {
    table.string("db_engine").length(16).nullable();
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::define;
    use crate::migrations::render;

    /// One plain `add column` that takes `NULL` and has no default: no row is rewritten.
    #[test]
    fn adds_one_nullable_column_without_a_default() {
        for sql in [
            render::sqlite_change("tenants", define),
            render::mysql_change("tenants", define),
        ] {
            let sql = sql.to_lowercase();
            assert_eq!(sql.lines().count(), 1, "{sql}");
            assert!(sql.contains("alter table `tenants` add"), "{sql}");
            assert!(sql.contains("`db_engine` varchar"), "{sql}");
            assert!(
                !sql.contains("not null") && !sql.contains("default"),
                "{sql}"
            );
        }
    }
}
