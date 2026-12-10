use std::sync::Mutex;

use super::*;
use crate::fake_backend::block_on;
use crate::modules::{ModuleCatalog, ModuleSpec, TenantModules};

#[derive(Default)]
struct MemLedger {
    rows: Mutex<BTreeSet<(String, String)>>,
}

impl SeedLedger for MemLedger {
    fn seeded<'a>(&'a self, tenant: &'a str) -> BoxFuture<'a, BackendResult<BTreeSet<String>>> {
        Box::pin(async move {
            let rows = self.rows.lock().unwrap();
            Ok(rows
                .iter()
                .filter(|(t, _)| t == tenant)
                .map(|(_, m)| m.clone())
                .collect())
        })
    }

    fn record<'a>(&'a self, tenant: &'a str, module: &'a str) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.rows
                .lock()
                .unwrap()
                .insert((tenant.to_owned(), module.to_owned()));
            Ok(())
        })
    }
}

/// A fake tenant table keyed by (tenant, code). Seeding upserts, so a rerun adds no rows.
#[derive(Default)]
struct Table {
    rows: Mutex<BTreeMap<(String, String), String>>,
    runs: Mutex<usize>,
}

fn upsert_seeder(table: Arc<Table>, code: &'static str, label: &'static str) -> SeederFn {
    Arc::new(move |tenant| {
        let table = table.clone();
        Box::pin(async move {
            *table.runs.lock().unwrap() += 1;
            table
                .rows
                .lock()
                .unwrap()
                .insert((tenant, code.to_owned()), label.to_owned());
            Ok(())
        })
    })
}

fn catalog() -> ModuleCatalog {
    ModuleCatalog::new([
        ModuleSpec::new("inventory").unwrap(),
        ModuleSpec::new("serials")
            .unwrap()
            .requires("inventory")
            .unwrap(),
    ])
    .unwrap()
}

fn registry(table: &Arc<Table>) -> ModuleSeeders {
    ModuleSeeders::new()
        .register("inventory", upsert_seeder(table.clone(), "unit", "Unit"))
        .register("serials", upsert_seeder(table.clone(), "serial", "Serial"))
}

#[test]
fn enabling_a_module_twice_seeds_once() {
    let (ledger, table) = (MemLedger::default(), Arc::new(Table::default()));
    let seeders = registry(&table);
    let mut tenant = TenantModules::core_only();

    let first = tenant.enable(&catalog(), "serials").unwrap();
    let report = block_on(on_modules_enabled(&ledger, &seeders, "a", &first)).unwrap();
    assert_eq!(report.seeded, vec!["inventory", "serials"]);
    assert_eq!(*table.runs.lock().unwrap(), 2);

    let second = tenant.enable(&catalog(), "serials").unwrap();
    assert!(second.is_empty());
    block_on(on_modules_enabled(&ledger, &seeders, "a", &second)).unwrap();
    assert_eq!(*table.runs.lock().unwrap(), 2, "no reseed");
}

#[test]
fn ledger_blocks_reseed_even_when_enable_reports_the_module_again() {
    let (ledger, table) = (MemLedger::default(), Arc::new(Table::default()));
    let seeders = registry(&table);
    let again = vec!["inventory".to_owned()];
    block_on(seed_modules(&ledger, &seeders, "a", &again)).unwrap();
    let report = block_on(seed_modules(&ledger, &seeders, "a", &again)).unwrap();
    assert!(report.seeded.is_empty());
    assert_eq!(report.skipped, vec!["inventory"]);
    assert_eq!(*table.runs.lock().unwrap(), 1);
}

#[test]
fn ledger_is_per_tenant() {
    let (ledger, table) = (MemLedger::default(), Arc::new(Table::default()));
    let seeders = registry(&table);
    let modules = vec!["inventory".to_owned()];
    block_on(seed_modules(&ledger, &seeders, "a", &modules)).unwrap();
    block_on(seed_modules(&ledger, &seeders, "b", &modules)).unwrap();
    assert_eq!(*table.runs.lock().unwrap(), 2);
}

#[test]
fn seeders_are_idempotent_when_run_again_directly() {
    let table = Arc::new(Table::default());
    let seeders = registry(&table);
    for _ in 0..3 {
        block_on(seeders.run("a", "inventory")).unwrap();
    }
    assert_eq!(table.rows.lock().unwrap().len(), 1, "upsert keeps one row");
}

#[test]
fn failed_seeder_is_not_recorded_and_runs_again_later() {
    let ledger = MemLedger::default();
    let failing: SeederFn = Arc::new(|_| Box::pin(async { Err(BackendError::new("boom")) }));
    let seeders = ModuleSeeders::new().register("inventory", failing);
    let modules = vec!["inventory".to_owned()];
    assert!(block_on(seed_modules(&ledger, &seeders, "a", &modules)).is_err());
    assert!(block_on(ledger.seeded("a")).unwrap().is_empty());
}

#[test]
fn module_without_a_seeder_is_recorded_and_runs_nothing() {
    let ledger = MemLedger::default();
    let seeders = ModuleSeeders::new();
    let modules = vec!["core".to_owned()];
    let report = block_on(seed_modules(&ledger, &seeders, "a", &modules)).unwrap();
    assert_eq!(report.seeded, vec!["core"]);
    assert!(!seeders.has("core"));
}
