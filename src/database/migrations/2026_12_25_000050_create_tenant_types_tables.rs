use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Central tables of tenant types (ADR-0016). `tenant_types` has one row for each tenant that has a
/// type; the types themselves are in the application's module file. `tenant_module_exceptions` has one
/// row for each module that somebody turned off for one tenant, so that it is not taken for a module the
/// file added later. Modules a tenant has beyond its type need no row: `tenant_modules` has them.
///
/// Deleting a tenant deletes its rows. Built with the framework's schema builder, so it runs on MySQL,
/// MariaDB, PostgreSQL and SQLite.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenant_types", define).await?;
    tx.schema()
        .create("tenant_module_exceptions", define_exceptions)
        .await
}

/// The blueprints, kept apart from `migrate` so the tests can render them for each dialect.
fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");

    table.string("tenant_id").primary();
    table.string("type_key").length(64);
    table.timestamp("set_at").nullable().precision(0);
    table.string("set_by").nullable();

    table
        .foreign("tenant_id")
        .references("tenants", "id")
        .name("tenant_types_tenant_id_foreign")
        .cascade_on_update()
        .cascade_on_delete();
}

fn define_exceptions(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");

    table.string("tenant_id");
    table.string("module_key").length(64);
    table.timestamp("set_at").nullable().precision(0);
    table.string("set_by").nullable();

    table.primary(["tenant_id", "module_key"]);
    table
        .foreign("tenant_id")
        .references("tenants", "id")
        .name("tenant_module_exceptions_tenant_id_foreign")
        .cascade_on_update()
        .cascade_on_delete();
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::{define, define_exceptions};
    use crate::migrations::render;

    #[test]
    fn both_tables_render_and_go_with_their_tenant() {
        let types = render::sqlite("tenant_types", define);
        assert!(!types.contains("utf8mb4"), "{types}");
        for sql in [
            render::mysql("tenant_types", define),
            render::mysql("tenant_module_exceptions", define_exceptions),
        ] {
            assert!(sql.contains("on delete cascade"), "{sql}");
        }
    }
}
