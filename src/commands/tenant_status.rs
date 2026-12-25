//! Console commands `tenant:activate` and `tenant:suspend`, over [`set_status`].
//!
//! Both write `tenants.status` on the central connection: `--connection`, or the application's
//! default connection name (`laravel::config().database.default`, which keeps the central name
//! when tenancy points the runtime default at its fail-closed sentinel). The central database name
//! comes from the registered [`TenantAdmin`], as for `tenant:drop`; without one the command fails
//! and writes nothing.
//!
//! The command runs in its own process, so it cannot clear a web server's tenant cache. Servers see
//! the new status within about 30 seconds with `TenancyServiceProvider`, or at once when the application calls
//! `registry().invalidate_tenant(&id)` (for example from a `TenantActivated` or `TenantSuspended`
//! listener). The command prints that reminder after a change.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use crate::ops::admin::{AdminError, CentralTenants, TenantAdmin, set_status, status_name};
use crate::request_path::FOLLOWED;
use crate::tenant::TenantStatus;

fn failure(err: AdminError) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

/// Sets the status and prints what changed.
async fn run(
    admin: &dyn TenantAdmin,
    connection: Option<String>,
    id: &str,
    new_status: TenantStatus,
    console: &mut Console,
) -> laravel::Result<()> {
    let connection = connection.unwrap_or_else(|| laravel::config().database.default.clone());
    let central = CentralTenants {
        connection: &connection,
        database: admin.central_database(),
    };
    let previous = set_status(central, id, new_status).await.map_err(failure)?;
    let now = status_name(new_status);
    if previous == new_status {
        console.line(format!("Tenant {id} is already {now}; nothing changed."));
    } else {
        console.line(format!("Tenant {id}: {} -> {now}", status_name(previous)));
        console.line(format!(
            "Running servers follow within {FOLLOWED}, or at once after the application calls \
             registry().invalidate_tenant for this tenant. An application without \
             TenancyServiceProvider follows when TENANCY_PRO_CACHE_TTL ends."
        ));
    }
    Ok(())
}

/// Switch a tenant on so it serves requests. Refuses an unknown tenant, the central database row
/// and a tenant whose `tenant:create` has not finished. Safe to repeat.
#[derive(clap::Parser)]
#[command(name = "tenant:activate")]
struct TenantActivate {
    /// The tenant id.
    id: String,
    /// The central database connection. Defaults to the application's default connection.
    #[arg(long)]
    connection: Option<String>,
}

#[laravel::console::command]
impl TenantActivate {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        run(
            &*admin,
            self.connection,
            &self.id,
            TenantStatus::Active,
            console,
        )
        .await
    }
}

/// Suspend a tenant so it serves nothing. Refuses an unknown tenant and the central database row.
/// Safe to repeat.
#[derive(clap::Parser)]
#[command(name = "tenant:suspend")]
struct TenantSuspend {
    /// The tenant id.
    id: String,
    /// The central database connection. Defaults to the application's default connection.
    #[arg(long)]
    connection: Option<String>,
}

#[laravel::console::command]
impl TenantSuspend {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        run(
            &*admin,
            self.connection,
            &self.id,
            TenantStatus::Suspended,
            console,
        )
        .await
    }
}

/// Registers `tenant:activate` and `tenant:suspend`.
pub fn register(app: &mut Registrar) {
    app.commands()
        .add::<TenantActivate>()
        .add::<TenantSuspend>();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use laravel::testing::MakesConsoleRequests;

    use super::*;
    use crate::backend::{BackendError, BoxFuture};
    use crate::ops::admin::TenantSummary;
    use crate::tenant::{DatabaseName, TenantId};

    /// A port that knows only the central database name. The status commands use nothing else.
    struct Admin;

    impl TenantAdmin for Admin {
        fn central_database(&self) -> &str {
            "central_db"
        }
        fn list(&self) -> BoxFuture<'_, Result<Vec<TenantSummary>, BackendError>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn find<'a>(
            &'a self,
            _id: &'a TenantId,
        ) -> BoxFuture<'a, Result<Option<TenantSummary>, BackendError>> {
            Box::pin(async { Ok(None) })
        }
        fn drop_tenant<'a>(
            &'a self,
            _id: &'a TenantId,
            _database: &'a DatabaseName,
        ) -> BoxFuture<'a, Result<bool, BackendError>> {
            Box::pin(async { Err(BackendError::new("not used")) })
        }
    }

    fn app() -> laravel::Application {
        laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_services(|app: &mut Registrar| {
                register(app);
                app.instance_as::<dyn TenantAdmin>(Arc::new(Admin));
            })
            .create()
    }

    #[laravel::test]
    async fn status_commands_are_in_the_framework_command_list() {
        let app = app();
        let definition = app.scope(async || laravel::console::commands()).await;
        assert!(definition.find_subcommand("tenant:activate").is_some());
        assert!(definition.find_subcommand("tenant:suspend").is_some());
    }

    #[laravel::test]
    async fn an_invalid_id_fails_before_any_database_is_used() {
        let app = app();
        app.command("tenant:activate Bad.Id --connection=unregistered")
            .await
            .assert_failed();
        app.command("tenant:suspend Bad.Id --connection=unregistered")
            .await
            .assert_failed();
    }

    #[laravel::test]
    async fn an_unregistered_central_connection_fails_and_writes_nothing() {
        let app = app();
        app.command("tenant:suspend acme --connection=unregistered")
            .await
            .assert_failed();
    }
}
