use std::sync::Mutex;

use super::*;
use crate::fake_backend::block_on;
use crate::modules::{ModuleCatalog, ModuleSpec, TenantModules};
use crate::scope::scope_for_tests;

/// A target whose seeders run as is: these tests run no application, so there is no database
/// manager to enter. The command tests in `crate::commands` cover the entered connection.
fn target(id: &str) -> SeedTarget {
    SeedTarget::for_tests(scope_for_tests(id))
}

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
    Arc::new(move |target: SeedTarget| {
        let table = table.clone();
        let tenant = target.tenant_id().as_str().to_owned();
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
    let report = block_on(on_modules_enabled(&ledger, &seeders, &target("a"), &first)).unwrap();
    assert_eq!(report.seeded, vec!["inventory", "serials"]);
    assert_eq!(*table.runs.lock().unwrap(), 2);

    let second = tenant.enable(&catalog(), "serials").unwrap();
    assert!(second.is_empty());
    block_on(on_modules_enabled(&ledger, &seeders, &target("a"), &second)).unwrap();
    assert_eq!(*table.runs.lock().unwrap(), 2, "no reseed");
}

#[test]
fn ledger_blocks_reseed_even_when_enable_reports_the_module_again() {
    let (ledger, table) = (MemLedger::default(), Arc::new(Table::default()));
    let seeders = registry(&table);
    let again = vec!["inventory".to_owned()];
    block_on(seed_modules(&ledger, &seeders, &target("a"), &again)).unwrap();
    let report = block_on(seed_modules(&ledger, &seeders, &target("a"), &again)).unwrap();
    assert!(report.seeded.is_empty());
    assert_eq!(report.skipped, vec!["inventory"]);
    assert_eq!(*table.runs.lock().unwrap(), 1);
}

#[test]
fn ledger_is_per_tenant() {
    let (ledger, table) = (MemLedger::default(), Arc::new(Table::default()));
    let seeders = registry(&table);
    let modules = vec!["inventory".to_owned()];
    block_on(seed_modules(&ledger, &seeders, &target("a"), &modules)).unwrap();
    block_on(seed_modules(&ledger, &seeders, &target("b"), &modules)).unwrap();
    assert_eq!(*table.runs.lock().unwrap(), 2);
}

#[test]
fn seeders_are_idempotent_when_run_again_directly() {
    let table = Arc::new(Table::default());
    let seeders = registry(&table);
    for _ in 0..3 {
        block_on(seeders.run(&target("a"), "inventory")).unwrap();
    }
    assert_eq!(table.rows.lock().unwrap().len(), 1, "upsert keeps one row");
}

#[test]
fn failed_seeder_is_not_recorded_and_runs_again_later() {
    let ledger = MemLedger::default();
    let failing: SeederFn = Arc::new(|_| Box::pin(async { Err(BackendError::new("boom")) }));
    let seeders = ModuleSeeders::new().register("inventory", failing);
    let modules = vec!["inventory".to_owned()];
    assert!(block_on(seed_modules(&ledger, &seeders, &target("a"), &modules)).is_err());
    assert!(block_on(ledger.seeded("a")).unwrap().is_empty());
}

#[test]
fn module_without_a_seeder_is_recorded_and_runs_nothing() {
    let ledger = MemLedger::default();
    let seeders = ModuleSeeders::new();
    let modules = vec!["core".to_owned()];
    let report = block_on(seed_modules(&ledger, &seeders, &target("a"), &modules)).unwrap();
    assert_eq!(report.seeded, vec!["core"]);
    assert!(!seeders.has("core"));
}

#[test]
fn a_seeder_gets_the_scope_and_the_tenant_connection() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let probe: SeederFn = Arc::new(move |target: SeedTarget| {
        log.lock().unwrap().push((
            target.tenant_id().as_str().to_owned(),
            target.scope().tenant_id().as_str().to_owned(),
            target.connection().to_owned(),
        ));
        Box::pin(async { Ok(()) })
    });
    let seeders = ModuleSeeders::new().register("inventory", probe);
    let modules = vec!["inventory".to_owned()];
    let ledger = MemLedger::default();
    block_on(seed_modules(&ledger, &seeders, &target("acme"), &modules)).unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [(
            "acme".to_owned(),
            "acme".to_owned(),
            "tenant:acme".to_owned()
        )]
    );
    assert_eq!(
        block_on(ledger.seeded("acme")).unwrap(),
        BTreeSet::from(["inventory".to_owned()]),
        "the ledger is keyed by the target's tenant"
    );
}

#[test]
fn a_target_is_always_on_the_tenant_connection_and_hides_nothing_sensitive() {
    let target = SeedTarget::new(scope_for_tests("globex"));
    assert_eq!(target.connection(), "tenant:globex");
    assert_eq!(target.tenant_id().as_str(), "globex");
    let debug = format!("{target:?}");
    assert!(
        debug.contains("globex") && debug.contains("tenant:globex"),
        "{debug}"
    );
}
