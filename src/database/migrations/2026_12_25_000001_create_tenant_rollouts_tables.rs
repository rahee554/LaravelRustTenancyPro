use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Central tables of rolling tenant migrations (`crate::rolling`): `tenant_rollouts` has one row per
/// rollout and `tenant_rollout_tenants` one per tenant in it. Times are in seconds since the Unix
/// epoch, and every number is a signed 64-bit integer, which each database has.
///
/// `active_key` is unique, and `NULL` once a rollout is finished: the database refuses a second
/// unfinished one. `worker` and `lease_until` say which process works on it and until when it
/// counts as alive. `revision` is written first in every change, which locks the row.
///
/// No foreign key to `tenants`: a tenant deleted during a rollout stays in its report.
///
/// Built with the framework's schema builder, so it runs on MySQL, MariaDB, PostgreSQL and SQLite.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenant_rollouts", define).await?;
    tx.schema()
        .create("tenant_rollout_tenants", define_tenants)
        .await
}

/// The blueprints, kept apart from `migrate` so the tests can render them for each dialect.
fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");

    table.big_integer("id").primary();
    table.string("active_key").length(8).nullable();
    table.string("state").length(16);
    table.big_integer("batch_size");
    table.big_integer("batch_pause");
    table.big_integer("revision");
    table.string("worker").length(32).nullable();
    table.big_integer("lease_until");
    table.big_integer("started_at");
    table.big_integer("finished_at").nullable();

    table
        .unique("active_key")
        .name("tenant_rollouts_active_key_unique");
}

fn define_tenants(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");

    table.big_integer("rollout_id");
    table.string("tenant_id");
    table.big_integer("seq");
    table.big_integer("batch");
    table.string("state").length(16);
    table.big_integer("attempts");
    table.big_integer("applied");
    table.big_integer("late");
    table.text("message").nullable();
    table.big_integer("started_at").nullable();
    table.big_integer("finished_at").nullable();

    table.primary(["rollout_id", "tenant_id"]);
    table
        .index(["rollout_id", "state", "batch", "seq"])
        .name("tenant_rollout_tenants_turn_index");
    table
        .foreign("rollout_id")
        .references("tenant_rollouts", "id")
        .name("tenant_rollout_tenants_rollout_id_foreign")
        .cascade_on_delete();
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::{define, define_tenants};
    use crate::migrations::render;

    #[test]
    fn renders_for_mysql_and_sqlite() {
        let sqlite = render::sqlite("tenant_rollouts", define);
        assert!(!sqlite.contains("utf8mb4"), "{sqlite}");
        assert!(sqlite.contains("tenant_rollouts_active_key_unique"), "{sqlite}");
        let mysql = render::mysql("tenant_rollouts", define);
        assert!(mysql.contains("`lease_until` bigint not null"), "{mysql}");
        let sqlite = render::sqlite("tenant_rollout_tenants", define_tenants);
        assert!(sqlite.contains("primary key (`rollout_id`, `tenant_id`)"), "{sqlite}");
        let mysql = render::mysql("tenant_rollout_tenants", define_tenants);
        assert!(mysql.contains("on delete cascade"), "{mysql}");
    }
}
