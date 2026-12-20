//! Console commands `tenant:migrate` and `tenancy:check` (D-007).
//!
//! Both are thin: they parse arguments, call [`crate::ops`] and print. The database access comes
//! from a [`TenancyBackend`] that the application registers with
//! `Registrar::instance_as::<dyn TenancyBackend>`. Without one, a command fails with the
//! container's error and writes nothing.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use crate::backend::TenancyBackend;
use crate::domain::Domain;
use crate::ops;
use crate::seeding::{ModuleSeeders, SeedLedger, seed_modules};

mod backup;
mod tenant_admin;

fn failure(err: ops::OpsError) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

/// Run pending tenant migrations for one tenant, chosen by its domain.
#[derive(clap::Parser)]
#[command(name = "tenant:migrate")]
struct TenantMigrate {
    /// The host of the tenant to migrate. Normalized as in request handling.
    #[arg(long)]
    domain: String,
    /// Show what would run and write nothing.
    #[arg(long)]
    dry_run: bool,
}

#[laravel::console::command]
impl TenantMigrate {
    async fn handle(
        self,
        backend: Inject<dyn TenancyBackend>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let report = ops::migrate_tenant(&*backend, &self.domain, self.dry_run)
            .await
            .map_err(failure)?;
        for line in report.lines() {
            console.line(line);
        }
        Ok(())
    }
}

/// Report pending migrations and seeders. Read only.
#[derive(clap::Parser)]
#[command(name = "tenancy:check")]
struct TenancyCheck {
    /// Check only the tenant that owns this host. Without it, the central database and every
    /// tenant are checked.
    #[arg(long)]
    domain: Option<String>,
}

#[laravel::console::command]
impl TenancyCheck {
    async fn handle(
        self,
        backend: Inject<dyn TenancyBackend>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let entries = ops::check(&*backend, self.domain.as_deref())
            .await
            .map_err(failure)?;
        for entry in entries {
            for line in entry.lines() {
                console.line(line);
            }
        }
        Ok(())
    }
}

/// Run the seeders of one module for one tenant, only if the seed ledger does not list it (D-006).
#[derive(clap::Parser)]
#[command(name = "tenant:seed")]
struct TenantSeed {
    /// The host of the tenant to seed. Normalized as in request handling.
    #[arg(long)]
    domain: String,
    /// The module whose seeders to run. Seeds once per tenant; enablement is not checked yet.
    #[arg(long)]
    module: String,
}

#[laravel::console::command]
impl TenantSeed {
    async fn handle(
        self,
        backend: Inject<dyn TenancyBackend>,
        ledger: Inject<dyn SeedLedger>,
        seeders: Inject<ModuleSeeders>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let domain = Domain::parse(&self.domain)
            .map_err(|err| laravel::Error::msg(format!("invalid domain: {err}")))?;
        let tenant = backend
            .tenant_for_domain(&domain)
            .await
            .map_err(|err| laravel::Error::msg(err.to_string()))?
            .ok_or_else(|| {
                laravel::Error::msg(format!("no tenant owns the domain `{}`", domain.as_str()))
            })?;
        let report = seed_modules(&*ledger, &seeders, &tenant, &[self.module])
            .await
            .map_err(|err| laravel::Error::msg(err.to_string()))?;
        for module in &report.seeded {
            console.line(format!("Seeded: {module}"));
        }
        for module in &report.skipped {
            console.line(format!("Already seeded: {module}"));
        }
        Ok(())
    }
}

/// Registers `tenant:migrate`, `tenancy:check` and `tenant:seed` with the framework's command list.
pub fn register(app: &mut Registrar) {
    app.commands()
        .add::<TenantMigrate>()
        .add::<TenancyCheck>()
        .add::<TenantSeed>();
    backup::register(app);
    tenant_admin::register(app);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use laravel::testing::MakesConsoleRequests;

    use super::*;
    use crate::fake_backend::FakeBackend;
    use crate::plan::Target;

    fn app(store: Arc<FakeBackend>) -> laravel::Application {
        laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_services(move |app: &mut Registrar| {
                register(app);
                app.instance_as::<dyn TenancyBackend>(store.clone());
            })
            .create()
    }

    fn store() -> Arc<FakeBackend> {
        Arc::new(
            FakeBackend::default()
                .tenant("a", "a.example.com", &["core_1", "inv_1"], &["core_1"])
                .seeders(Target::Tenant("a".into()), &["inventory"]),
        )
    }

    #[laravel::test]
    async fn commands_are_in_the_framework_command_list() {
        let app = app(store());
        let definition = app.scope(async || laravel::console::commands()).await;
        assert!(definition.find_subcommand("tenant:migrate").is_some());
        assert!(definition.find_subcommand("tenancy:check").is_some());
        assert!(definition.find_subcommand("tenant:seed").is_some());
    }

    #[derive(Default)]
    struct Ledger(std::sync::Mutex<std::collections::BTreeSet<String>>);

    impl SeedLedger for Ledger {
        fn seeded<'a>(
            &'a self,
            _tenant: &'a str,
        ) -> crate::backend::BoxFuture<
            'a,
            crate::backend::BackendResult<std::collections::BTreeSet<String>>,
        > {
            Box::pin(async move { Ok(self.0.lock().unwrap().clone()) })
        }

        fn record<'a>(
            &'a self,
            _tenant: &'a str,
            module: &'a str,
        ) -> crate::backend::BoxFuture<'a, crate::backend::BackendResult<()>> {
            Box::pin(async move {
                self.0.lock().unwrap().insert(module.to_owned());
                Ok(())
            })
        }
    }

    #[laravel::test]
    async fn seed_command_seeds_once_then_reports_already_seeded() {
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = runs.clone();
        let seeders = ModuleSeeders::new().register(
            "inventory",
            Arc::new(move |_| {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            }),
        );
        let backend = store();
        let ledger: Arc<dyn SeedLedger> = Arc::new(Ledger::default());
        let app = laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_services(move |app: &mut Registrar| {
                register(app);
                app.instance_as::<dyn TenancyBackend>(backend.clone());
                app.instance_as::<dyn SeedLedger>(ledger.clone());
                app.instance(seeders.clone());
            })
            .create();
        let line = "tenant:seed --domain=a.example.com --module=inventory";
        app.command(line)
            .await
            .assert_successful()
            .assert_output_contains("Seeded: inventory");
        app.command(line)
            .await
            .assert_successful()
            .assert_output_contains("Already seeded: inventory");
        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
        app.command("tenant:seed --domain=nobody.example.com --module=inventory")
            .await
            .assert_failed();
    }

    #[laravel::test]
    async fn dry_run_through_the_console_leaves_the_row_count_unchanged() {
        let store = store();
        let app = app(store.clone());
        let rows = store.total_rows();
        app.command("tenant:migrate --domain=a.example.com --dry-run")
            .await
            .assert_successful()
            .assert_output_contains("Pending before: inv_1");
        assert_eq!(store.total_rows(), rows);
        assert_eq!(store.writes(), 0);
    }

    #[laravel::test]
    async fn migrate_through_the_console_writes_only_pending() {
        let store = store();
        let app = app(store.clone());
        app.command("tenant:migrate --domain=a.example.com")
            .await
            .assert_successful()
            .assert_output_contains("Pending after: none");
        assert_eq!(store.total_rows(), 2);
        assert_eq!(store.writes(), 1);
    }

    #[laravel::test]
    async fn unknown_domain_through_the_console_fails_and_writes_nothing() {
        let store = store();
        let app = app(store.clone());
        app.command("tenant:migrate --domain=nobody.example.com")
            .await
            .assert_failed();
        assert_eq!(store.writes(), 0);
    }

    /// Stub for the live-database checks. It fails loudly until FEAT-004-F3 provides MySQL.
    #[test]
    #[ignore = "needs live MySQL: FEAT-004-F3 blocked"]
    fn live_mysql_tenant_migrate_and_dry_run_row_counts() {
        panic!(
            "not implemented: needs a live MySQL database (FEAT-004-F3 is blocked); it must run \
             tenant:migrate and check that a dry run leaves the migrations row count unchanged"
        );
    }

    #[laravel::test]
    async fn check_through_the_console_is_read_only() {
        let store = store();
        let app = app(store.clone());
        app.command("tenancy:check --domain=a.example.com")
            .await
            .assert_successful()
            .assert_output_contains("pending seeders: inventory");
        assert_eq!(store.writes(), 0);
        assert_eq!(store.total_rows(), 1);
    }
}
