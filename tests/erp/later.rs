//! The application changed its file: what happens to the tenants that are there.

use laravel::db::Migrations;
use laravel_database::db::migrations::MigrationsInternals as _;

use super::steps::SHOP;
use super::{FILE, PREFIX, Stage, count, fails, generated, has, holds, migrate, modules, ok};

fn replace(file: &str, from: &str, to: &str) -> String {
    assert_eq!(file.matches(from).count(), 1, "{from} in the example");
    file.replace(from, to)
}

/// The next version: a new migration in core, repairs for every shop, and `expires_on` now for
/// every tenant with stock.
fn next() -> String {
    let core = r#""create_customers_table"]"#;
    let file = replace(
        FILE,
        core,
        r#""create_customers_table", "add_phone_to_customers_table"]"#,
    );
    let shop = r#""label": "Shop", "modules": ["sales"]"#;
    let file = replace(
        &file,
        shop,
        r#""label": "Shop", "modules": ["sales", "repairs"]"#,
    );
    let expires = r#"["add_expires_on_to_products_table"]"#;
    let file = replace(&file, expires, "[]");
    let stock = r#"["create_units_table", "create_products_table"]"#;
    let more =
        r#"["create_units_table", "create_products_table", "add_expires_on_to_products_table"]"#;
    replace(&file, stock, more)
}

fn every_migration() -> Migrations {
    let mut all = super::migrations();
    all.add(generated::later());
    all
}

pub async fn a_changed_file(stage: &dyn Stage) {
    let app = stage.app(modules(&next(), every_migration()));
    app.boot().await.expect("boots");
    let said = ok(&app, "tenant:module:plan").await;
    let of = |id: &str| {
        let part = said.split_once(&format!("{id}:\n")).expect(id).1;
        let lines = part.lines().take_while(|line| line.starts_with("  "));
        lines.collect::<Vec<_>>().join("\n")
    };
    has(&of("shop1"), "Missing modules: repairs");
    has(&of("shop1"), "add_phone_to_customers_table");
    // The moved migration waits where it never ran, and only there.
    has(&of("shop1"), "add_expires_on_to_products_table");
    assert!(!of("pharm1").contains("expires_on"), "{said}");
    assert!(!of("pharm1").contains("Missing"), "{said}");
    has(&said, "Nothing was changed.");
    holds(stage, &app, "shop1", &SHOP).await;

    ok(&app, "tenant:module:plan --save").await;
    for id in ["shop1", "pharm1", "work1"] {
        migrate(&app, id).await;
        let said = ok(&app, &format!("tenant:module:plan {id}")).await;
        has(&said, &format!("{id}: up to date"));
    }
    let shop = [&SHOP[..], &["repair_jobs", "products.expires_on"]].concat();
    holds(stage, &app, "shop1", &shop).await;
    assert_eq!(
        count(stage, &app, "shop1", "units").await,
        3,
        "the data stays"
    );
}

/// `repairs` and the type `workshop` are gone from the code.
pub async fn a_module_is_removed(stage: &dyn Stage) {
    let file = next();
    let (before, rest) = file.split_once("    \"repairs\": {").expect("the module");
    let after = rest.split_once("    },\n").expect("its end").1;
    let file = format!("{before}{after}");
    let file = replace(&file, r#"["sales", "repairs"]"#, r#"["sales"]"#);
    let workshop = r#",
    "workshop": { "label": "Workshop", "modules": ["inventory", "repairs"] }"#;
    let file = replace(&file, workshop, "");
    let left: Vec<_> = every_migration()
        .by_name()
        .into_iter()
        .filter(|(name, _)| !name.ends_with("create_repair_jobs_table"))
        .map(|(_, migration)| *migration)
        .collect();
    let app = stage.app(modules(&file, Migrations::__new(0, false, left)));
    app.boot().await.expect("boots");
    let said = fails(&app, "tenant:module:plan").await;
    has(&said, "PROBLEM: has the module repairs");
    has(
        &said,
        "PROBLEM: its type workshop is no longer in the application",
    );
    has(&said, "pharm1: up to date");
    fails(&app, "tenant:migrate --domain=shop1.erp.test").await;
    ok(&app, "tenant:module:disable shop1 repairs").await;
    migrate(&app, "shop1").await;
    let said = ok(&app, "tenant:module:plan shop1").await;
    has(&said, "Done and not expected now (kept, never run again):");
    let shop = [&SHOP[..], &["repair_jobs", "products.expires_on"]].concat();
    holds(stage, &app, "shop1", &shop).await;
    assert!(!said.contains(PREFIX), "no database name is shown");
}
