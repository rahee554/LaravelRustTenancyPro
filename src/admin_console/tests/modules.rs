//! Modules on a SQLite central database: the store and the rules. Default data is in
//! `module_seeding.rs`.

mod setup;

use laravel::Application;
use laravel::container::resolve;
pub(super) use setup::{app, app_typed, app_with, catalog};

use super::world::{SHOP, World};
use super::{Scratch, central};
use crate::ModuleMigrations;
use crate::commands::TenantModuleStore;
use crate::module_rules::{Change, Refusal, Rules, Start};
use crate::modules::TenantModules;
use crate::ops::tenant_start::start_modules;
use crate::tenant::TenantId;

/// A booted application with the tenants `acme` and `beta`.
pub(super) async fn shop() -> (Application, World, Scratch) {
    let scratch = Scratch::new();
    drop(scratch.migrated().await);
    let world = World::new(&scratch.0, &[]);
    let app = app(&scratch, &[], &world);
    app.boot().await.expect("boots");
    app.scope(async || {
        for id in ["acme", "beta"] {
            let domain = format!("{id}.example.com");
            world
                .tenant(id, id, "active", &[&domain], Some(&SHOP))
                .await;
        }
    })
    .await;
    (app, world, scratch)
}

async fn store() -> laravel::container::Inject<dyn TenantModuleStore> {
    resolve::<dyn TenantModuleStore>().await.expect("a store")
}

pub(super) fn id(text: &str) -> TenantId {
    TenantId::new(text).expect("an id")
}

pub(super) async fn set(tenant: &str, change: Change) -> Option<Result<Vec<String>, Refusal>> {
    let done = store().await.change(&id(tenant), &change, "alice").await;
    done.expect("stored")
        .map(|result| result.map(|diff| diff.added))
}

async fn rows(tenant: &str) -> Vec<String> {
    let found = store().await.stored(&id(tenant)).await.expect("reads");
    found.expect("the tenant")
}

#[laravel::test]
async fn a_tenant_without_the_module_never_gets_its_migrations() {
    let (app, world, _scratch) = shop().await;
    app.scope(async || {
        let added = set("acme", Change::On("sales".into())).await;
        assert_eq!(added, Some(Ok(vec!["stock".into(), "sales".into()])));
        let migrations = resolve::<ModuleMigrations>().await.expect("migrations");
        let names = |stored: Vec<String>| {
            let tenant =
                TenantModules::from_selection(&catalog(), stored.iter().map(String::as_str))
                    .expect("modules");
            let set = migrations.for_tenant(&catalog(), &tenant).expect("a set");
            format!("{set:?}")
        };
        assert!(names(rows("acme").await).contains("create_tenants_table"));
        assert!(!names(rows("beta").await).contains("create_tenants_table"));
        let _ = &world;
    })
    .await;
}

#[laravel::test]
async fn needed_modules_stay_and_hostile_keys_and_tenants_write_nothing() {
    let (app, _world, _scratch) = shop().await;
    app.scope(async || {
        set("acme", Change::On("sales".into())).await;
        let refused = set("acme", Change::Off("stock".into())).await;
        assert!(matches!(refused, Some(Err(_))), "{refused:?}");
        for key in ["", "../core", "x' OR '1'='1", &"a".repeat(500), "core"] {
            let refused = set("acme", Change::Off(key.to_owned())).await;
            assert!(matches!(refused, Some(Err(_))), "{key:?}");
        }
        assert_eq!(rows("acme").await, ["sales", "stock"]);
        assert!(set("ghost", Change::On("sales".into())).await.is_none());
        assert_eq!(
            central()
                .table("tenant_modules")
                .count()
                .await
                .expect("counts"),
            2
        );
    })
    .await;
}

#[laravel::test]
async fn a_change_never_writes_the_tenant_id() {
    let (app, _world, _scratch) = shop().await;
    app.scope(async || {
        central()
            .query(
                "CREATE TRIGGER no_id_write BEFORE UPDATE OF id ON tenants \
                 BEGIN SELECT RAISE(ABORT, 'the id was written'); END",
            )
            .statement()
            .await
            .expect("a trigger");
        set("acme", Change::On("stock".into())).await;
        assert_eq!(rows("acme").await, ["stock"]);
    })
    .await;
}

#[laravel::test]
async fn changes_at_once_leave_no_module_without_what_it_needs() {
    let (app, _world, _scratch) = shop().await;
    app.scope(async || {
        for _ in 0..10 {
            set("acme", Change::On("stock".into())).await;
            let store = store().await;
            let tenant = id("acme");
            let on = Change::On("sales".into());
            let off = Change::Off("stock".into());
            // A busy database may refuse one of them; neither may leave a gap.
            let _ = futures_util::future::join(
                store.change(&tenant, &on, "a"),
                store.change(&tenant, &off, "b"),
            )
            .await;
            let rows = rows("acme").await;
            assert!(
                !rows.contains(&"sales".to_owned()) || rows.contains(&"stock".to_owned()),
                "{rows:?}"
            );
            set("acme", Change::Off("sales".into())).await;
        }
    })
    .await;
}

#[laravel::test]
async fn rules_are_stored_and_a_new_tenant_starts_with_them() {
    let (app, _world, _scratch) = shop().await;
    app.scope(async || {
        let rules = Rules::new([("sales".to_owned(), Start::Default)]);
        let save = async |rules: &Rules, revision| {
            let saved = store().await.save_rules(rules, "alice", revision).await;
            saved.expect("saves")
        };
        assert!(save(&rules, 0).await);
        // A second writer who read what the first one read.
        assert!(!save(&Rules::default(), 0).await);
        assert_eq!(store().await.rules().await.expect("reads"), rules);
        assert_eq!(store().await.rules_revision().await.expect("reads"), 1);
        let started = start_modules(&id("acme"), None, "console").await;
        assert_eq!(started, Ok(vec!["stock".into(), "sales".into()]));
        let chosen = start_modules(&id("beta"), Some(&[]), "console").await;
        assert_eq!(chosen, Ok(Vec::new()));
        assert!(rows("beta").await.is_empty());
    })
    .await;
}
