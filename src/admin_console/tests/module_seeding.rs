//! Default data on real tenant files: one tenant only, once, and going on after a failure.

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db;

use super::central;
use super::modules::{id, set, shop};
use super::world::{SHOP, World};
use crate::commands::tenant_seed::by_id::seed_tenant;
use crate::module_rules::Change;
use crate::ops::backup::StopFlag;
use crate::sqlite::{SqliteDirectory, TenantFile};
use crate::tenant::DatabaseName;

async fn emails(world: &World, tenant: &str) -> u64 {
    let directory = SqliteDirectory::new(&world.base).expect("a directory");
    let database = DatabaseName::new("app").expect("a name");
    let file = TenantFile::for_tenant(&directory, &id(tenant), &database).expect("a path");
    let options = SqliteOptions::new().filename(file.path());
    let connection = db::manager()
        .connect(ConnectionConfig::sqlite(options))
        .expect("connects");
    let count = connection.table("customers").count().await.expect("counts");
    connection.disconnect();
    count
}

#[laravel::test]
async fn a_seeder_reaches_its_own_tenant_only_and_runs_once() {
    let (app, world, _scratch) = shop().await;
    app.scope(async || {
        // A table of the same name on the central database: a stray write would land in it.
        central()
            .query(SHOP[0])
            .statement()
            .await
            .expect("a central table");
        set("acme", Change::On("sales".into())).await;
        set("beta", Change::On("sales".into())).await;
        let stop = StopFlag::default();
        let done = seed_tenant("acme", None, &stop).await.expect("seeds");
        assert_eq!(done.added, ["stock", "sales"]);
        assert_eq!(emails(&world, "acme").await, 5);
        assert_eq!(emails(&world, "beta").await, 3);
        assert_eq!(
            central().table("customers").count().await.expect("counts"),
            0
        );
        let again = seed_tenant("acme", None, &stop).await.expect("repeats");
        assert!(again.added.is_empty(), "{again:?}");
        assert_eq!(emails(&world, "acme").await, 5);
    })
    .await;
}

#[laravel::test]
async fn a_failure_half_way_is_told_without_its_text_and_can_go_on() {
    let (app, world, _scratch) = shop().await;
    app.scope(async || {
        set("acme", Change::On("sales".into())).await;
        let marker = world.base.join("broken-seeder");
        std::fs::write(&marker, "").expect("a marker");
        let stop = StopFlag::default();
        let failed = seed_tenant("acme", None, &stop).await.expect_err("fails");
        assert_eq!(failed.added, ["stock"]);
        assert!(!failed.words.contains("hunter2"), "{}", failed.words);
        std::fs::remove_file(&marker).expect("removed");
        let done = seed_tenant("acme", None, &stop).await.expect("goes on");
        assert_eq!(
            (done.added, done.already),
            (vec!["sales".into()], vec!["stock".into()])
        );
        assert_eq!(emails(&world, "acme").await, 5);
    })
    .await;
}

#[laravel::test]
async fn a_module_that_is_off_gets_no_default_data() {
    let (app, world, _scratch) = shop().await;
    app.scope(async || {
        let stop = StopFlag::default();
        assert!(seed_tenant("acme", Some("sales"), &stop).await.is_err());
        assert_eq!(emails(&world, "acme").await, 3);
    })
    .await;
}

#[laravel::test]
async fn a_suspension_during_a_run_stops_before_the_next_module() {
    let (app, world, _scratch) = shop().await;
    app.scope(async || {
        set("acme", Change::On("sales".into())).await;
        std::fs::write(world.base.join("suspend-acme"), "").expect("a marker");
        let stop = StopFlag::default();
        let failed = seed_tenant("acme", None, &stop).await.expect_err("stops");
        assert_eq!(failed.added, ["stock"]);
        assert!(
            failed.words.contains("no longer active"),
            "{}",
            failed.words
        );
        assert_eq!(emails(&world, "acme").await, 4);
    })
    .await;
}

#[laravel::test]
async fn a_ledger_that_cannot_be_written_is_not_called_a_seeder_failure() {
    let (app, world, _scratch) = shop().await;
    app.scope(async || {
        set("acme", Change::On("stock".into())).await;
        central()
            .query(
                "CREATE TRIGGER no_ledger BEFORE INSERT ON tenant_seed_ledger \
                 BEGIN SELECT RAISE(ABORT, 'made up'); END",
            )
            .statement()
            .await
            .expect("a trigger");
        let stop = StopFlag::default();
        let failed = seed_tenant("acme", None, &stop).await.expect_err("fails");
        assert!(failed.words.contains("was added"), "{}", failed.words);
        assert_eq!(emails(&world, "acme").await, 4);
    })
    .await;
}
