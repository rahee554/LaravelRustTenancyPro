//! Measuring and showing database sizes, on the made-up SQLite tenants.

use std::time::Duration;

use laravel::db::{Values, col};

use super::{BASE, Site};
use crate::admin_console::sizes::{change, store_now};
use crate::admin_console::store::sizes as store;
use crate::admin_console::tests::central;
use crate::admin_console::tests::world::SHOP;
use crate::admin_console::{now, sizes};
use crate::ops::usage::SPLIT_LIMIT;
use crate::sqlite::{SqliteDirectory, TenantFile};

async fn page(site: &Site, path: &str, cookie: &str) -> String {
    let response = site.get(&format!("{BASE}{path}"), Some(cookie)).await;
    assert_eq!(
        response.status().as_u16(),
        200,
        "{path}: {}",
        response.text()
    );
    response.text()
}

#[laravel::test]
async fn measured_unreachable_and_dropped_tenants() {
    let (site, world) = Site::with_world(&[]).await;
    site.app
        .scope(async || {
            world
                .tenant("acme", "Acme", "active", &[], Some(&SHOP))
                .await;
            world
                .tenant("bolt", "Bolt", "active", &[], Some(&SHOP))
                .await;
            world.tenant("legacy-x", "Old", "active", &[], None).await;

            let (words, failed) = store_now(&[]).await.expect("measures");
            assert!(failed, "{words}");
            assert!(words.starts_with("Measured 2."), "{words}");
            let conn = central();
            let acme = store::find(&conn, "acme")
                .await
                .expect("reads")
                .expect("kept");
            assert!(acme.total.is_some_and(|bytes| bytes > 0));
            assert_eq!(acme.tables, Some(2));
            assert!(acme.index.is_some_and(|bytes| bytes > 0), "{acme:?}");
            assert_eq!(acme.previous, None);

            // The file goes away: the size stays, marked.
            std::fs::remove_dir_all(world.base.join("acme")).expect("removes");
            let (_, failed) = store_now(&["acme".to_owned()]).await.expect("runs");
            assert!(failed);
            let after = store::find(&conn, "acme")
                .await
                .expect("reads")
                .expect("kept");
            assert_eq!((after.total, after.taken_at), (acme.total, acme.taken_at));
            assert!(after.problem.is_some());

            // A tenant dropped without its event leaves at the next full run.
            conn.table("tenants")
                .filter(col("id").eq("bolt"))
                .delete()
                .await
                .expect("drops");
            store_now(&[]).await.expect("measures");
            assert!(store::find(&conn, "bolt").await.expect("reads").is_none());
            assert!(store_now(&["bolt".to_owned()]).await.is_err());
        })
        .await;

    let cookie = site.sign_in().await;
    let list = page(&site, "/databases", &cookie).await;
    assert!(list.contains("acme/database"), "{list}");
    assert!(!list.contains("bolt/database"));
    assert!(!list.contains(&world.base.display().to_string()));
    for path in [
        "/databases?sort=%3Cscript%3E&page=999",
        "/tenants?sort=size",
    ] {
        let text = page(&site, path, &cookie).await;
        assert!(!text.contains("<script>"), "{path}");
    }
}

#[laravel::test]
async fn one_row_a_day_old_ones_removed_and_changes_against_them() {
    let (site, world) = Site::with_world(&[]).await;
    site.app
        .scope(async || {
            world
                .tenant("acme", "Acme", "active", &[], Some(&SHOP))
                .await;
            let conn = central();
            let today = change::day(now());
            for (days, bytes) in [(400, 1), (40, 1_000_000_000_i64), (8, 2_000_000_000)] {
                let row = Values::new()
                    .set("tenant_id", "acme")
                    .set("day", today - days)
                    .set("taken_at", (today - days) * 86_400)
                    .set("total_bytes", bytes)
                    .set("tables", 1i64);
                conn.table("tenancy_admin_sizes")
                    .insert(row)
                    .await
                    .expect("an earlier size");
            }
            store_now(&[]).await.expect("measures");
            let first = store::find(&conn, "acme").await.expect("reads");
            let first = first.expect("kept").total;
            // SQLite may have shortened its write-ahead log since, so the two need not be equal.
            store_now(&[]).await.expect("measures again");
            let row = store::find(&conn, "acme")
                .await
                .expect("reads")
                .expect("kept");
            assert_eq!(row.week.map(|p| p.bytes), Some(2_000_000_000));
            assert_eq!(row.month.map(|p| p.bytes), Some(1_000_000_000));
            assert!(first.is_some());
            assert_eq!(row.previous.map(|p| p.bytes), first);
            let days = conn.table("tenancy_admin_sizes").count().await;
            assert_eq!(days.expect("counts"), 3, "40, 8 and today");
        })
        .await;
    let cookie = site.sign_in().await;
    let tab = page(&site, "/tenants/acme/database", &cookie).await;
    assert!(
        tab.contains("Size by table") && tab.contains("<meter"),
        "{tab}"
    );
    assert!(tab.contains("customers_email_unique"), "{tab}");
    assert!(
        tab.contains("-1.8 GB since") || tab.contains("-1.9 GB since"),
        "{tab}"
    );
    assert!(!tab.contains("style="), "{tab}");
}

#[laravel::test]
async fn measuring_is_a_job_with_an_audit_row_and_needs_the_form() {
    let (site, _) = Site::with_world(&[]).await;
    let cookie = site.sign_in().await;
    let token = site.token(&cookie).await;
    let url = format!("{BASE}/databases/measure");
    let bad = site
        .post(
            &url,
            &[("csrf", &token), ("request", "short")],
            Some(&cookie),
        )
        .await;
    assert_eq!(bad.status().as_u16(), 422);
    assert_eq!(site.count("tenancy_admin_jobs").await, 0);
    let forged = site.post(&url, &[("csrf", "x")], Some(&cookie)).await;
    assert_ne!(forged.status().as_u16(), 303);
    let key = "k".repeat(crate::admin_console::jobs::REQUEST_KEY_LENGTH);
    let good = site
        .post(&url, &[("csrf", &token), ("request", &key)], Some(&cookie))
        .await;
    assert_eq!(good.status().as_u16(), 303, "{}", good.text());
    assert_eq!(site.audited("tenant.sizes", "started").await, 1);
    assert_eq!(sizes::ALL, "*sizes");
}

async fn statement(sql: &'static str) {
    central().query(sql).statement().await.expect("runs");
}

#[laravel::test]
async fn one_write_that_fails_does_not_end_the_run() {
    let (site, world) = Site::with_world(&[]).await;
    site.app
        .scope(async || {
            world
                .tenant("acme", "Acme", "active", &[], Some(&SHOP))
                .await;
            world
                .tenant("bolt", "Bolt", "active", &[], Some(&SHOP))
                .await;
            statement(
                "CREATE TRIGGER refuse_acme BEFORE INSERT ON tenancy_admin_size_latest \
                 WHEN NEW.tenant_id = 'acme' BEGIN SELECT RAISE(ABORT, 'refused'); END",
            )
            .await;
            statement(
                "INSERT INTO tenancy_admin_sizes (tenant_id, day, taken_at, total_bytes, tables) \
                 VALUES ('bolt', 1, 1, 1, 1)",
            )
            .await;
            let (words, failed) = store_now(&[]).await.expect("the run ends");
            assert!(failed && words.starts_with("Measured 1."), "{words}");
            assert!(words.contains("could not be stored"), "{words}");
            let conn = central();
            assert!(store::find(&conn, "bolt").await.expect("reads").is_some());
            let days = conn.table("tenancy_admin_sizes").count().await;
            assert_eq!(days.expect("counts"), 1, "the old day was still removed");
        })
        .await;
}

#[laravel::test]
async fn the_total_stands_without_the_parts_and_a_trigger_counts_nothing_twice() {
    let (site, world) = Site::with_world(&[]).await;
    site.app
        .scope(async || {
            world
                .tenant("acme", "Acme", "active", &[], Some(&SHOP))
                .await;
            let found = sizes::reach("acme").await.expect("reaches");
            let database = &found.tenant.database;
            let total = found.meter.total(&found.id, database).await;
            let total = total.expect("measures");

            let mut slow = total.clone();
            found
                .meter
                .split(&found.id, database, &mut slow, Duration::ZERO)
                .await;
            assert!(slow.bytes > 0 && slow.data_bytes.is_none(), "{slow:?}");

            let mut before = total.clone();
            found
                .meter
                .split(&found.id, database, &mut before, SPLIT_LIMIT)
                .await;
            assert!(before.data_bytes.is_some(), "{before:?}");
            // A trigger may have a table's name.
            let directory = SqliteDirectory::new(&world.base).expect("a directory");
            let file = TenantFile::for_tenant(&directory, &found.id, &database.name);
            let writer = rusqlite::Connection::open(file.expect("its file").path()).expect("opens");
            writer
                .execute_batch(
                    "CREATE TRIGGER customers AFTER DELETE ON customers BEGIN SELECT 1; END",
                )
                .expect("a trigger");
            drop(writer);
            let mut after = total.clone();
            found
                .meter
                .split(&found.id, database, &mut after, SPLIT_LIMIT)
                .await;
            assert_eq!(after.data_bytes, before.data_bytes);
            assert_eq!(after.index_bytes, before.index_bytes);
        })
        .await;
}

#[laravel::test]
async fn an_old_shared_mark_does_not_hide_a_database_that_can_be_read() {
    let (site, world) = Site::with_world(&[]).await;
    site.app
        .scope(async || {
            world
                .tenant("acme", "Acme", "active", &[], Some(&SHOP))
                .await;
            statement(
                "INSERT INTO tenancy_admin_size_latest (tenant_id, engine, tried_at) \
                 VALUES ('acme', 'shared', 1)",
            )
            .await;
        })
        .await;
    let cookie = site.sign_in().await;
    let tab = page(&site, "/tenants/acme/database", &cookie).await;
    assert!(tab.contains("Size by table"), "{tab}");
}
