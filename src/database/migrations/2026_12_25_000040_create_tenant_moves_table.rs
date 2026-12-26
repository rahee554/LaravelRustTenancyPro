use laravel::db::Transaction;
use laravel::db::schema::Blueprint;

/// Central `tenant_moves` table (`crate::moves`, ADR-0012): the journal of `tenant:convert` and
/// `tenant:copy`, one row per move. It survives a crash at any step and says what is left to do.
///
/// `active` is 1 until the move has ended and then `NULL`, so the unique key allows one unfinished
/// move per tenant. The `old_*` and `new_*` columns are the `db_*` columns of `tenants` for the two
/// databases. The passwords among them are stored readable, as in `tenants` (ADR-0004, section 7),
/// and are removed when the database they open is.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema().create("tenant_moves", define).await
}

fn define(table: &mut Blueprint) {
    table.charset("utf8mb4");
    table.collation("utf8mb4_unicode_ci");
    table.id();
    table.string("token").length(40);
    table.string("tenant_id");
    table.string("from_tenant").nullable();
    table.string("domain").nullable();
    table.string("state").length(16);
    table.string("kept").length(8).nullable();
    table.small_integer("active").nullable();
    table.string("run").length(40);
    table.big_integer("beat_at");
    table.big_integer("stop_wanted").default(0);
    table.big_integer("proof");
    for side in SIDES {
        table.string(side[0]).length(16).nullable();
        table.string(side[1]).nullable();
        table.string(side[2]).nullable();
        table.integer(side[3]).nullable();
        table.string(side[4]).length(64).nullable();
        table.string(side[5]).nullable();
        table.string(side[6]).nullable();
    }
    table.text("evidence").nullable();
    table.text("notes").nullable();
    table.big_integer("started_at");
    table.big_integer("switched_at").nullable();
    table.big_integer("changed_at");
    table.unique("token").name("tenant_moves_token_unique");
    table
        .unique(["tenant_id", "active"])
        .name("tenant_moves_one_active_unique");
    table
        .index("switched_at")
        .name("tenant_moves_switched_index");
}

const SIDES: [[&str; 7]; 2] = [
    [
        "old_engine",
        "old_database",
        "old_host",
        "old_port",
        "old_username",
        "old_password",
        "old_user_host",
    ],
    [
        "new_engine",
        "new_database",
        "new_host",
        "new_port",
        "new_username",
        "new_password",
        "new_user_host",
    ],
];

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::define;
    use crate::migrations::render;

    #[test]
    fn one_unfinished_move_per_tenant_on_every_engine() {
        let sqlite = render::sqlite("tenant_moves", define);
        assert!(
            sqlite.contains("tenant_moves_one_active_unique"),
            "{sqlite}"
        );
        let mysql = render::mysql("tenant_moves", define);
        assert!(mysql.contains("`active` smallint null"), "{mysql}");
        assert!(mysql.contains("(`tenant_id`, `active`)"), "{mysql}");
    }
}
