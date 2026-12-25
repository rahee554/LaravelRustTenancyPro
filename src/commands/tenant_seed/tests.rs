//! `tenant:seed` through the console: seeders run on the tenant's connection only, and every
//! refusal happens before a seeder runs (security review H2).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use laravel::testing::MakesConsoleRequests;

use super::*;
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::fake_backend::FakeBackend;
use crate::modules::{ModuleCatalog, ModuleSpec};
use crate::pool::tests::tenant;
use crate::seeding::SeederFn;
use crate::tenant::TenantStatus;

#[derive(Default)]
pub(super) struct Ledger(pub(super) Mutex<BTreeSet<String>>);

impl SeedLedger for Ledger {
    fn seeded<'a>(&'a self, _tenant: &'a str) -> BoxFuture<'a, BackendResult<BTreeSet<String>>> {
        Box::pin(async move { Ok(self.0.lock().unwrap().clone()) })
    }

    fn record<'a>(&'a self, _tenant: &'a str, module: &'a str) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.0.lock().unwrap().insert(module.to_owned());
            Ok(())
        })
    }
}

/// Tenants by the id they are looked up with. The value may carry another id, to model a lying
/// loader.
#[derive(Default)]
pub(super) struct Loader(pub(super) Mutex<BTreeMap<String, Tenant>>);

impl TenantLoader for Loader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move { Ok(self.0.lock().unwrap().get(id.as_str()).cloned()) })
    }
}

/// What each seeder run saw: the default connection, its target's connection, and whether that
/// connection was registered.
type Seen = Arc<Mutex<Vec<(String, String, bool)>>>;

fn probe(seen: Seen) -> SeederFn {
    Arc::new(move |target: SeedTarget| {
        let seen = seen.clone();
        Box::pin(async move {
            let manager = db::manager();
            let own = target.connection().to_owned();
            let registered = manager.connection_names().contains(&own);
            seen.lock()
                .unwrap()
                .push((manager.default_connection_name(), own, registered));
            Ok(())
        })
    })
}

struct Fixture {
    loader: Arc<Loader>,
    ledger: Arc<Ledger>,
    seen: Seen,
    app: laravel::Application,
}

/// Tenant `id` owns `<id>.example.com`, is active and has `pending` as its pending seeders. Only
/// `inventory` has a seeder.
fn fixture(id: &str, pending: &[&str]) -> Fixture {
    fixture_with(id, pending, |_| {})
}

fn fixture_with(
    id: &str,
    pending: &[&str],
    more: impl FnOnce(&mut Registrar) + 'static,
) -> Fixture {
    let backend = Arc::new(
        FakeBackend::default()
            .tenant(id, &format!("{id}.example.com"), &[], &[])
            .seeders(Target::Tenant(id.to_owned()), pending),
    );
    let loader = Arc::new(Loader::default());
    loader.0.lock().unwrap().insert(id.to_owned(), tenant(id));
    let ledger = Arc::new(Ledger::default());
    let seen: Seen = Arc::default();
    let seeders = ModuleSeeders::new().register("inventory", probe(seen.clone()));
    let (l, s) = (loader.clone(), ledger.clone());
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            crate::commands::register(app);
            app.instance_as::<dyn TenancyBackend>(backend.clone());
            app.instance_as::<dyn TenantLoader>(l.clone());
            app.instance_as::<dyn SeedLedger>(s.clone());
            app.instance(seeders.clone());
            app.instance(TenantEngine::MySql);
            more(app);
        })
        .create();
    Fixture {
        loader,
        ledger,
        seen,
        app,
    }
}

pub(super) fn line(id: &str, module: &str) -> String {
    format!("tenant:seed --domain={id}.example.com --module={module}")
}

impl Fixture {
    fn runs(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    fn recorded(&self) -> usize {
        self.ledger.0.lock().unwrap().len()
    }
}

// The database manager is shared by the lib tests; the lock keeps the registration checks serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn seeders_run_on_the_tenant_connection_once() {
    let _serial = crate::middleware::test_support::serial();
    let f = fixture("seed-ok", &["inventory"]);
    f.app
        .command(&line("seed-ok", "inventory"))
        .await
        .assert_successful()
        .assert_output_contains("Seeded: inventory");
    assert_eq!(
        *f.seen.lock().unwrap(),
        [(
            "seed:tenant:seed-ok".to_owned(),
            "seed:tenant:seed-ok".to_owned(),
            true
        )],
        "the seeder ran with the command's private tenant connection registered and as its default"
    );
    let (default, names) = f
        .app
        .scope(async || {
            let manager = db::manager();
            (
                manager.default_connection_name(),
                manager.connection_names(),
            )
        })
        .await;
    assert!(!default.starts_with("tenant:"), "outside it: {default}");
    assert!(
        !names.contains(&"seed:tenant:seed-ok".to_owned()),
        "the command removed the connection it registered"
    );
    assert!(
        !names.contains(&"tenant:seed-ok".to_owned()),
        "the pool budget's name was never registered"
    );

    f.app
        .command(&line("seed-ok", "inventory"))
        .await
        .assert_successful()
        .assert_output_contains("Already seeded: inventory");
    assert_eq!(f.runs(), 1, "the ledger stops a second run");
}

#[laravel::test]
async fn a_tenant_that_is_not_active_is_refused() {
    let f = fixture("seed-off", &["inventory"]);
    for status in [
        TenantStatus::Inactive,
        TenantStatus::Suspended,
        TenantStatus::Blocked,
    ] {
        if let Some(t) = f.loader.0.lock().unwrap().get_mut("seed-off") {
            t.status = status;
        }
        f.app
            .command(&line("seed-off", "inventory"))
            .await
            .assert_failed();
    }
    assert_eq!((f.runs(), f.recorded()), (0, 0));
}

#[laravel::test]
async fn a_module_that_is_not_enabled_or_has_no_seeder_is_refused() {
    // `inventory` has a seeder but is not pending: the tenant has not enabled it.
    let f = fixture("seed-mod", &[]);
    f.app
        .command(&line("seed-mod", "inventory"))
        .await
        .assert_failed();
    // `reports` is pending but has no seeder.
    let g = fixture("seed-none", &["reports"]);
    g.app
        .command(&line("seed-none", "reports"))
        .await
        .assert_failed();
    assert_eq!(
        (f.runs(), f.recorded(), g.runs(), g.recorded()),
        (0, 0, 0, 0)
    );
}

/// The module store of a tenant with one stored module, `shop`.
struct Stored(ModuleCatalog);

impl TenantModuleStore for Stored {
    fn catalog(&self) -> &ModuleCatalog {
        &self.0
    }

    fn stored<'a>(&'a self, _: &'a TenantId) -> BoxFuture<'a, BackendResult<Option<Vec<String>>>> {
        Box::pin(async { Ok(Some(vec!["shop".to_owned()])) })
    }

    fn insert<'a>(
        &'a self,
        _: &'a TenantId,
        _: &'a [String],
        _: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { unreachable!("seeding stores no module") })
    }

    fn remove<'a>(&'a self, _: &'a TenantId, _: &'a str) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { unreachable!("seeding removes no module") })
    }
}

/// A release made `shop` need `inventory`: the tenant has its tables, but no row says so.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn a_module_that_a_stored_one_needs_can_be_seeded() {
    let _serial = crate::middleware::test_support::serial();
    for (needs, runs) in [(true, 1), (false, 0)] {
        let shop = ModuleSpec::new("shop").unwrap();
        let shop = if needs {
            shop.requires("inventory").unwrap()
        } else {
            shop
        };
        let modules = [shop, ModuleSpec::new("inventory").unwrap()];
        let store = Arc::new(Stored(ModuleCatalog::new(modules).unwrap()));
        let f = fixture_with("seed-needs", &[], move |app| {
            app.instance_as::<dyn TenantModuleStore>(store);
        });
        let ran = f.app.command(&line("seed-needs", "inventory")).await;
        if needs {
            ran.assert_successful();
        } else {
            ran.assert_failed();
        }
        assert_eq!(f.runs(), runs);
    }
}

#[laravel::test]
async fn a_module_the_ledger_lists_is_reported_and_not_run_again() {
    let f = fixture("seed-done", &[]);
    f.ledger.0.lock().unwrap().insert("inventory".to_owned());
    f.app
        .command(&line("seed-done", "inventory"))
        .await
        .assert_successful()
        .assert_output_contains("Already seeded: inventory");
    assert_eq!(f.runs(), 0);
}

#[laravel::test]
async fn unknown_domains_unknown_tenants_and_lying_loaders_are_refused() {
    let f = fixture("seed-who", &["inventory"]);
    f.app
        .command("tenant:seed --domain=nobody.example.com --module=inventory")
        .await
        .assert_failed();
    // The domain names the tenant, but the loader does not know it.
    f.loader.0.lock().unwrap().clear();
    f.app
        .command(&line("seed-who", "inventory"))
        .await
        .assert_failed();
    // The loader answers with another tenant: never seeded.
    f.loader
        .0
        .lock()
        .unwrap()
        .insert("seed-who".to_owned(), tenant("seed-other"));
    f.app
        .command(&line("seed-who", "inventory"))
        .await
        .assert_failed();
    assert_eq!((f.runs(), f.recorded()), (0, 0));
}

#[laravel::test]
async fn invalid_database_settings_are_refused_before_any_seeder() {
    let f = fixture("seed-host", &["inventory"]);
    if let Some(t) = f.loader.0.lock().unwrap().get_mut("seed-host") {
        t.database.host = "db:0".to_owned();
    }
    f.app
        .command(&line("seed-host", "inventory"))
        .await
        .assert_failed();
    assert_eq!((f.runs(), f.recorded()), (0, 0));
}
