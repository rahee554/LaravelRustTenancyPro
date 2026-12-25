//! Console commands `tenant:migrate` and `tenancy:check` (D-007); `tenant:seed` is in
//! `src/commands/tenant_seed.rs`, and the `tenancy:server-*` commands over the
//! [`ServerDirectory`] port in `src/commands/server_admin.rs`.
//!
//! Both are thin: they parse arguments, call [`crate::ops`] and print. The database access comes
//! from a [`TenancyBackend`] that the application registers with
//! `Registrar::instance_as::<dyn TenancyBackend>`. Without one, a command fails with the
//! container's error and writes nothing.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use crate::backend::TenancyBackend;
use crate::ops;

mod backup;
mod server_admin;
mod tenancy_install;
mod tenant_admin;
mod tenant_db_users;
mod tenant_delete;
mod tenant_doctor;
pub(crate) mod tenant_domain;
mod tenant_maintenance;
mod tenant_migrate_fresh;
mod tenant_module;
mod tenant_pending;
mod tenant_rollout;
pub(crate) mod tenant_run;
pub(crate) mod tenant_seed;
mod tenant_status;
pub(crate) mod tenant_sync;
mod tenant_usage;

pub use server_admin::{RegisteredServer, ServerDirectory, TenantPlacement};
pub use tenant_module::TenantModuleStore;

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

/// Registers `tenant:migrate`, `tenancy:check` and `tenant:seed` with the framework's command list.
pub fn register(app: &mut Registrar) {
    app.commands().add::<TenantMigrate>().add::<TenancyCheck>();
    tenant_seed::register_command(app);
    backup::register(app);
    tenant_admin::register(app);
    tenant_db_users::register(app);
    tenant_delete::register(app);
    tenant_domain::register(app);
    tenant_status::register(app);
    tenant_maintenance::register(app);
    tenant_migrate_fresh::register(app);
    tenant_module::register(app);
    tenant_pending::register(app);
    tenant_rollout::register(app);
    tenant_run::register(app);
    tenant_sync::register(app);
    tenant_usage::register(app);
    server_admin::register(app);
    tenancy_install::register(app);
    tenant_doctor::register(app);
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
