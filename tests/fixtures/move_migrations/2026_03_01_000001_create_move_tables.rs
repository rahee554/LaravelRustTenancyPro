use laravel::db::{Driver, Transaction};

/// One column of every kind the package carries over, composite keys, a foreign key, a long table
/// and the tables `tenant:copy` leaves empty.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("people", |table| {
            table.id();
            table.string("name").length(100);
            table.string("note").nullable();
            table.unique("name");
        })
        .await?;
    // MariaDB has the type `uuid` from 10.7 on, and the test server is 10.4.
    let without_uuid = tx.driver() == Driver::MariaDb;
    tx.schema()
        .create("kinds", |table| {
            table.big_integer("id").primary();
            table.small_integer("small");
            table.integer("whole").nullable();
            table.big_integer("big");
            table.decimal("price", 15, 4).nullable();
            table.double("ratio").nullable();
            table.boolean("flag").nullable();
            table.date("day").nullable();
            table.date_time("moment").nullable();
            table.binary("body").nullable();
            table.json("extra").nullable();
            if without_uuid {
                table.char("tag").length(36).nullable();
            } else {
                table.uuid("tag").nullable();
            }
            table.text("words").nullable();
        })
        .await?;
    tx.schema()
        .create("pairs", |table| {
            table.foreign_id("person_id");
            table.string("code").length(20);
            table.integer("amount");
            table.primary(["person_id", "code"]);
            table.foreign("person_id").references("people", "id");
        })
        .await?;
    tx.schema()
        .create("big", |table| {
            table.id();
            table.string("value").length(60);
        })
        .await?;
    tx.schema()
        .create("sessions", |table| {
            table.string("id").length(40).primary();
            table.text("payload");
        })
        .await
}
