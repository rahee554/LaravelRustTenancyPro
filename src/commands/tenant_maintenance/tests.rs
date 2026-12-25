//! `tenant:maintenance` through the framework's console, and (feature `sqlite`) against a real
//! `tenancy_maintenance` table on a SQLite central connection.

use std::sync::Arc;

use laravel::testing::MakesConsoleRequests;

use super::*;
use crate::backend::{BackendError, BoxFuture};
use crate::ops::admin::TenantSummary;
use crate::tenant::{DatabaseName, TenantId, TenantStatus};

/// A port that knows the tenant `acme` only.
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
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<TenantSummary>, BackendError>> {
        Box::pin(async move {
            Ok((id.as_str() == "acme").then(|| TenantSummary {
                id: id.clone(),
                status: TenantStatus::Active,
                domains: Vec::new(),
                host: "db.internal".to_owned(),
                database: DatabaseName::new("tenant_acme").expect("valid name"),
            }))
        })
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
async fn the_command_is_in_the_framework_command_list() {
    let app = app();
    let definition = app.scope(async || laravel::console::commands()).await;
    assert!(definition.find_subcommand("tenant:maintenance").is_some());
}

#[laravel::test]
async fn bad_arguments_fail_before_any_database_is_used() {
    let app = app();
    for line in [
        "tenant:maintenance enable acme --confirm=acme --connection=unregistered",
        "tenant:maintenance on --connection=unregistered",
        "tenant:maintenance on acme --all --confirm=acme --connection=unregistered",
        "tenant:maintenance on acme --confirm=wrong --connection=unregistered",
        "tenant:maintenance on --all --confirm=acme --connection=unregistered",
        "tenant:maintenance status --all --connection=unregistered",
    ] {
        app.command(line).await.assert_failed();
    }
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use laravel::config::database::{ConnectionConfig, SqliteOptions};
    use laravel::testing::MakesConsoleRequests;

    use super::*;

    /// The table as the central migration creates it, in SQLite's dialect.
    const CREATE: &str = "CREATE TABLE tenancy_maintenance (scope VARCHAR(80) NOT NULL PRIMARY \
        KEY, message TEXT NULL, retry_after BIGINT NULL, started_at BIGINT NOT NULL)";

    fn sqlite_app() -> laravel::Application {
        let path = std::env::temp_dir().join(format!("tp_maint_{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_config(move |config, _| {
                let options = SqliteOptions::new().filename(&path).create_if_missing(true);
                config
                    .database
                    .connections
                    .insert("central".into(), ConnectionConfig::sqlite(options));
                config.database.default = "central".into();
            })
            .with_services(|app: &mut Registrar| {
                register(app);
                app.instance_as::<dyn TenantAdmin>(Arc::new(Admin));
            })
            .create()
    }

    #[laravel::test]
    async fn on_status_and_off_round_trip_through_the_central_table() {
        let app = sqlite_app();
        app.scope(async || {
            let conn = laravel::db::connection("central").expect("central connection");
            conn.query(CREATE).statement().await.expect("table created");
        })
        .await;

        app.command("tenant:maintenance status")
            .await
            .assert_successful()
            .assert_output_contains("Nothing is in maintenance.");
        app.command(
            "tenant:maintenance on --all --confirm=all --message=Upgrading --retry-after=90",
        )
        .await
        .assert_successful()
        .assert_output_contains("all tenants: maintenance started.");
        // The same again changes nothing; a new message is an update; a wrong --confirm writes
        // nothing.
        app.command(
            "tenant:maintenance on --all --confirm=all --message=Upgrading --retry-after=90",
        )
        .await
        .assert_output_contains("nothing changed");
        app.command("tenant:maintenance on --all --confirm=all --message=Later --retry-after=90")
            .await
            .assert_output_contains("maintenance message updated");
        app.command("tenant:maintenance on acme --confirm=globex")
            .await
            .assert_failed();
        app.command("tenant:maintenance on ghost --confirm=ghost")
            .await
            .assert_failed();
        app.command("tenant:maintenance on acme --confirm=acme")
            .await
            .assert_successful();
        app.command("tenant:maintenance status")
            .await
            .assert_successful()
            .assert_output_contains("tenant acme: since")
            .assert_output_contains("all tenants: since")
            .assert_output_contains("retry after 90s, message: Later")
            .assert_output_missing("ghost");

        app.command("tenant:maintenance off --all")
            .await
            .assert_output_contains("maintenance ended.");
        app.command("tenant:maintenance off --all")
            .await
            .assert_output_contains("nothing changed");
        app.command("tenant:maintenance off acme")
            .await
            .assert_successful();
        app.command("tenant:maintenance status")
            .await
            .assert_output_contains("Nothing is in maintenance.");
    }
}
