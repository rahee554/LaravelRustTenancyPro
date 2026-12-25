//! The example's migrations for every set of modules a tenant can have, and for every way to get
//! there. What each migration makes and uses is written here by hand, not read from the file, so
//! a mistake in the file or in the selection shows.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use laravel_database::db::migrations::MigrationsInternals as _;

use super::super::AppModules;
use super::ERP;
use crate::modules::TenantModules;
use crate::seeding::{ModuleSeeders, SeedFuture, SeedTarget};

// The SQLite scenario loads the same files.
#[allow(missing_docs, clippy::duplicate_mod)]
mod generated {
    laravel::db::migrations!(pub fn all = "tests/fixtures/erp/migrations");
}

/// A migration by the end of its name, the modules that must all be on, what it makes, and the
/// tables it needs.
type Fact = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static [&'static str],
);

const FACTS: [Fact; 11] = [
    ("create_sessions_table", &[], "sessions", &[]),
    ("create_customers_table", &[], "customers", &[]),
    (
        "create_activity_log_table",
        &["activity"],
        "activity_log",
        &[],
    ),
    ("create_units_table", &["inventory"], "units", &[]),
    (
        "create_products_table",
        &["inventory"],
        "products",
        &["units"],
    ),
    (
        "create_invoices_table",
        &["sales"],
        "invoices",
        &["customers"],
    ),
    (
        "create_invoice_lines_table",
        &["sales"],
        "invoice_lines",
        &["invoices", "products"],
    ),
    (
        "create_loyalty_points_table",
        &["loyalty"],
        "loyalty_points",
        &["customers", "invoices"],
    ),
    (
        "create_repair_jobs_table",
        &["repairs"],
        "repair_jobs",
        &["customers"],
    ),
    (
        "add_expires_on_to_products_table",
        &["pharmacy"],
        "products.expires_on",
        &["products"],
    ),
    (
        "add_batch_no_to_invoice_lines_table",
        &["sales", "pharmacy"],
        "invoice_lines.batch_no",
        &["invoice_lines"],
    ),
];

/// Each module with everything it needs, directly or not.
const NEEDS: [(&str, &[&str]); 6] = [
    ("activity", &[]),
    ("inventory", &[]),
    ("sales", &["inventory"]),
    ("loyalty", &["sales", "inventory"]),
    ("repairs", &[]),
    ("pharmacy", &["inventory"]),
];

type Set = BTreeSet<&'static str>;

fn example() -> AppModules {
    let nothing = |_: SeedTarget| -> SeedFuture { Box::pin(async { Ok(()) }) };
    let seeders = ModuleSeeders::new().register("UnitsSeeder", Arc::new(nothing));
    AppModules::from_json(ERP, generated::all(), seeders).expect("the example is right")
}

/// What the package gives a tenant with these modules, in the order the framework runs it, as the
/// numbers of `FACTS`.
fn given(modules: &AppModules, on: &Set) -> Vec<usize> {
    let tenant = TenantModules::from_selection(&modules.catalog, on.iter().copied());
    let tenant = tenant.expect("modules of the example");
    let set = modules.migrations.for_tenant(&modules.catalog, &tenant);
    let set = set.expect("a set");
    set.validate().expect("each name once");
    set.by_name()
        .into_keys()
        .map(|name| {
            let fact = FACTS.iter().position(|fact| name.ends_with(fact.0));
            fact.unwrap_or_else(|| panic!("{name} is not in the table of this test"))
        })
        .collect()
}

/// What the tenant should get, from the table above alone.
fn expected(on: &Set) -> BTreeSet<usize> {
    let due = |fact: &Fact| fact.1.iter().all(|module| on.contains(module));
    (0..FACTS.len()).filter(|n| due(&FACTS[*n])).collect()
}

/// Runs the ones that did not run yet. Each must find the tables it uses.
fn migrate(run: &[usize], done: &mut BTreeSet<usize>, how: &str) {
    let mut made: Set = done.iter().map(|n| FACTS[*n].2).collect();
    for n in run {
        if done.insert(*n) {
            for table in FACTS[*n].3 {
                assert!(
                    made.contains(table),
                    "{} runs before `{table}`: {how}",
                    FACTS[*n].0
                );
            }
            assert!(
                made.insert(FACTS[*n].2),
                "{} is made twice: {how}",
                FACTS[*n].2
            );
        }
    }
}

fn with_needs(chosen: impl Iterator<Item = usize>) -> Set {
    chosen
        .flat_map(|n| std::iter::once(NEEDS[n].0).chain(NEEDS[n].1.iter().copied()))
        .collect()
}

#[test]
fn every_set_of_modules_gets_exactly_its_migrations_in_an_order_that_works() {
    let modules = example();
    let mut sets = BTreeSet::new();
    for bits in 0..1_u32 << NEEDS.len() {
        let on = with_needs((0..NEEDS.len()).filter(|n| bits & (1 << n) != 0));
        let run = given(&modules, &on);
        let once: BTreeSet<usize> = run.iter().copied().collect();
        assert_eq!(once.len(), run.len(), "one runs twice for {on:?}");
        assert_eq!(once, expected(&on), "for {on:?}");
        migrate(&run, &mut BTreeSet::new(), &format!("{on:?}"));
        sets.insert(on);
    }
    // activity and repairs are free (4); inventory with sales, loyalty and pharmacy: 1 + 6 + 0.
    assert_eq!(sets.len(), 4 * 7);
}

/// Every state a tenant can reach by turning modules on and off and migrating at any moment.
#[test]
fn no_way_through_the_modules_runs_a_migration_too_early_or_twice() {
    let modules = example();
    let sets: BTreeMap<Set, Vec<usize>> = (0..1_u32 << NEEDS.len())
        .map(|bits| with_needs((0..NEEDS.len()).filter(|n| bits & (1 << n) != 0)))
        .map(|on| {
            let run = given(&modules, &on);
            (on, run)
        })
        .collect();
    let mut seen = BTreeSet::new();
    let mut open = VecDeque::from([(Set::new(), BTreeSet::new())]);
    while let Some((on, done)) = open.pop_front() {
        if !seen.insert((on.clone(), done.clone())) {
            continue;
        }
        let mut migrated = done.clone();
        migrate(&sets[&on], &mut migrated, &format!("{on:?} after {done:?}"));
        // Nothing the tenant should have is left out.
        assert!(expected(&on).is_subset(&migrated), "{on:?}");
        open.push_back((on.clone(), migrated));
        for (n, (module, _)) in NEEDS.iter().enumerate() {
            let mut next = on.clone();
            if on.contains(module) {
                let needed =
                    |other: &(&str, &[&str])| on.contains(other.0) && other.1.contains(module);
                if NEEDS.iter().any(needed) {
                    continue;
                }
                next.remove(module);
            } else {
                next.extend(with_needs(std::iter::once(n)));
            }
            open.push_back((next, done.clone()));
        }
    }
    assert!(seen.len() > 1000, "only {} states", seen.len());
}

/// A migration that moved to another module is known by its name: a tenant that ran it does not run
/// it again, and one that gets it with the other module runs it once.
#[test]
fn a_moved_migration_keeps_its_name() {
    let moved = ERP
        .replace(
            "\"create_repair_jobs_table\"]",
            "\"create_repair_jobs_table\", \"add_expires_on_to_products_table\"]",
        )
        .replace("[\"add_expires_on_to_products_table\"]", "[]")
        .replace("\"label\": \"Repairs\",", "\"needs\": [\"inventory\"],");
    assert_ne!(moved, ERP);
    let nothing = |_: SeedTarget| -> SeedFuture { Box::pin(async { Ok(()) }) };
    let seeders = ModuleSeeders::new().register("UnitsSeeder", Arc::new(nothing));
    let after = AppModules::from_json(&moved, generated::all(), seeders).expect("a right file");
    let before = example();
    let names = |modules: &AppModules, on: &[&'static str]| -> BTreeSet<usize> {
        given(modules, &on.iter().copied().collect())
            .into_iter()
            .collect()
    };
    let expires = 9;
    let old = names(&before, &["inventory", "pharmacy"]);
    assert!(old.contains(&expires));
    let now = names(&after, &["inventory", "pharmacy", "repairs"]);
    let new_ones: Vec<usize> = now.difference(&old).copied().collect();
    assert_eq!(new_ones, [8], "only the table of the repairs module is new");
}
