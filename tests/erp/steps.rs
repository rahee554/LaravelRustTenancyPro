//! The steps with the first file.

use laravel::Application;

use super::{Stage, count, create, domain, fails, has, holds, migrate, ok};

/// What each type has right after `tenant:create`.
pub const SHOP: [&str; 7] = [
    "sessions",
    "customers",
    "activity_log",
    "units",
    "products",
    "invoices",
    "invoice_lines",
];

pub async fn a_tenant_of_each_type(stage: &dyn Stage, app: &Application) {
    let said = ok(app, "tenant:module:check").await;
    has(&said, "OK: 7 modules, 11 migrations, 3 tenant types.");
    let said = ok(app, "tenant:module:show --type=pharmacy").await;
    has(&said, "Pharmacy (pharmacy): from its type");
    has(&said, "Stock (inventory): needed by");
    has(&said, "Activity log (activity): rule: every tenant");
    has(&said, "add_batch_no_to_invoice_lines_table");
    // A wrong type makes nothing.
    let said = fails(
        app,
        "tenant:create nope --domain=nope.erp.test --type=bakery",
    )
    .await;
    has(&said, "Use one of: pharmacy, shop, workshop.");
    assert!(!ok(app, "tenant:list").await.contains("nope"));

    has(&create(app, "shop1", "--type=shop").await, "Modules: ");
    create(app, "pharm1", "--type=pharmacy").await;
    create(app, "work1", "--type=workshop").await;
    holds(stage, app, "shop1", &SHOP).await;
    let mut pharmacy = SHOP.to_vec();
    pharmacy.extend(["products.expires_on", "invoice_lines.batch_no"]);
    holds(stage, app, "pharm1", &pharmacy).await;
    let workshop = [
        "sessions",
        "customers",
        "activity_log",
        "units",
        "products",
        "repair_jobs",
    ];
    holds(stage, app, "work1", &workshop).await;
    let said = ok(app, "tenant:module:plan").await;
    for id in ["shop1", "pharm1", "work1"] {
        has(&said, &format!("{id}: up to date"));
    }
}

pub async fn default_data_is_added_once(stage: &dyn Stage, app: &Application) {
    ok(app, "tenant:activate shop1").await;
    let seed = format!(
        "tenant:seed --domain={} --module=inventory",
        domain("shop1")
    );
    has(&ok(app, &seed).await, "Seeded: inventory");
    has(&ok(app, &seed).await, "Already seeded: inventory");
    assert_eq!(count(stage, app, "shop1", "units").await, 3);
    assert_eq!(count(stage, app, "pharm1", "units").await, 0);
}

/// `batch_no` needs sales and pharmacy: it comes with whichever is turned on last, once.
pub async fn both_orders_of_a_pair(stage: &dyn Stage, app: &Application) {
    let workshop = [
        "sessions",
        "customers",
        "activity_log",
        "units",
        "products",
        "repair_jobs",
    ];
    let with_sales = [&SHOP[..], &["repair_jobs"]].concat();
    let with_pharmacy = [&workshop[..], &["products.expires_on"]].concat();
    let with_both = [
        &with_sales[..],
        &["products.expires_on", "invoice_lines.batch_no"],
    ]
    .concat();
    for (id, order) in [
        ("first", [("sales", &with_sales), ("pharmacy", &with_both)]),
        (
            "second",
            [("pharmacy", &with_pharmacy), ("sales", &with_both)],
        ),
    ] {
        create(app, id, "--type=workshop").await;
        for (module, wanted) in order {
            ok(app, &format!("tenant:module:enable {id} {module}")).await;
            migrate(app, id).await;
            holds(stage, app, id, wanted).await;
        }
        let said = ok(app, &format!("tenant:module:show {id}")).await;
        has(&said, "add_batch_no_to_invoice_lines_table (done)");
        has(&said, "More than its type: Sales (sales)");
        assert!(!said.contains("waiting"), "{said}");
    }
}

pub async fn another_type_only_adds(stage: &dyn Stage, app: &Application) {
    let said = ok(app, "tenant:module:type work1 shop").await;
    has(&said, "Turns on: sales");
    has(&said, "Stays on, though not from the new type: repairs");
    has(&said, "Nothing was changed.");
    let before = [
        "sessions",
        "customers",
        "activity_log",
        "units",
        "products",
        "repair_jobs",
    ];
    has(
        &ok(app, "tenant:module:show work1").await,
        "Type: Workshop (workshop)",
    );
    holds(stage, app, "work1", &before).await;

    ok(app, "tenant:module:type work1 shop --save").await;
    migrate(app, "work1").await;
    let after = [&SHOP[..], &["repair_jobs"]].concat();
    holds(stage, app, "work1", &after).await;
    let said = ok(app, "tenant:module:show work1").await;
    has(&said, "Type: Shop (shop)");
    has(&said, "More than its type: Repairs (repairs)");
    let refused = fails(app, "tenant:module:type work1 bakery --save").await;
    has(&refused, "there is no tenant type `bakery`");
}

/// A module turned off keeps its columns, and neither the plan nor the type turns it on again.
pub async fn an_exception_stays(stage: &dyn Stage, app: &Application) {
    ok(app, "tenant:module:disable pharm1 pharmacy").await;
    let said = ok(app, "tenant:module:plan pharm1 --save").await;
    has(&said, "Left off: pharmacy, turned off for this tenant");
    has(&said, "Done and not expected now (kept, never run again):");
    ok(app, "tenant:module:type pharm1 pharmacy --save").await;
    let said = ok(app, "tenant:module:show pharm1").await;
    has(&said, "Turned off for this tenant: pharmacy");
    let mut all = SHOP.to_vec();
    all.extend(["products.expires_on", "invoice_lines.batch_no"]);
    holds(stage, app, "pharm1", &all).await;
    // On again: nothing runs twice.
    ok(app, "tenant:module:enable pharm1 pharmacy").await;
    migrate(app, "pharm1").await;
    has(
        &ok(app, "tenant:module:plan pharm1").await,
        "pharm1: up to date",
    );
    holds(stage, app, "pharm1", &all).await;
    // The rule "always" cannot be turned off.
    let refused = fails(app, "tenant:module:disable shop1 activity").await;
    has(&refused, "for every tenant");
}
