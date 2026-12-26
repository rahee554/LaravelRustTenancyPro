//! A job that arrives while its tenant moves to another database (`crate::moves`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db::{self, Migrations, Values, col};
use laravel::time::ExactDuration;
use laravel_database::db::migrations::Migrator;

use super::*;
use crate::TenancyServiceProvider;
use crate::backend::{BackendError, BoxFuture};
use crate::middleware::{ConnectionSettings, TenantContext, TenantEngine};
use crate::moves::MoveState;
use crate::pool::tests::tenant;
use crate::pool::{PoolBudget, PoolLimits};
use crate::sqlite::SqliteDirectory;
use crate::tenant::{Tenant, TenantId};

struct Loader;

impl TenantLoader for Loader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move { Ok(Some(tenant(id.as_str()))) })
    }
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn app(base: &std::path::Path, runtime: TenantJobRuntime) -> Application {
    let options = SqliteOptions::new()
        .filename(base.join("central.sqlite"))
        .create_if_missing(true);
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_config(move |config, _| {
            let central = ConnectionConfig::sqlite(options);
            let connections = &mut config.database.connections;
            connections.insert("central".into(), central);
            config.database.default = "central".into();
        })
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
        })
        .with_services(move |app| {
            app.instance(runtime);
        })
        .create()
}

#[laravel::test]
async fn a_job_waits_in_every_state_in_which_the_tenant_could_lose_its_writes() {
    let base = std::env::temp_dir().join(format!("tp_job_moving_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("a scratch folder");
    let scratch = Scratch(base);
    // The two tenants' databases: empty files are valid SQLite databases.
    for id in ["mva", "mvb"] {
        std::fs::write(scratch.0.join(format!("tenant_{id}.sqlite")), b"").expect("a file");
    }
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::from(Duration::from_secs(10)),
        idle_timeout: ExactDuration::from(Duration::from_secs(60)),
    };
    let pools = PoolBudget::new(PoolLimits::new(4, 300, 100).expect("limits"));
    let runtime = TenantJobRuntime::new(Arc::new(Loader), pools, settings).with_engine(
        TenantEngine::sqlite(SqliteDirectory::flat(&scratch.0).expect("a directory")),
    );
    let app = app(&scratch.0, runtime.clone());
    app.scope(async || {
        let conn = db::connection("central").expect("central");
        let mut set = Migrations::default();
        set.add(crate::migrations::central_migrations());
        Migrator {
            connection: conn.clone(),
            migrations: &set,
        }
        .migrate(|_| {})
        .await
        .expect("central migrations");
        let context = |id: &str| TenantContext::new(Arc::new(tenant(id)));
        let (moving, other) = (context("mva"), context("mvb"));
        assert!(runtime.lease_context(&moving).await.is_ok(), "no move yet");

        let row = Values::new()
            .set("token", "t1")
            .set("tenant_id", "mva")
            .set("state", "open")
            .set("active", 1)
            .set("run", "r1")
            .set("beat_at", 0)
            .set("proof", 1)
            .set("started_at", 1)
            .set("changed_at", 1);
        conn.table("tenant_moves")
            .insert(row)
            .await
            .expect("a move");
        for state in MoveState::ALL {
            conn.table("tenant_moves")
                .filter(col("token").eq("t1"))
                .update(Values::new().set("state", state.as_str()))
                .await
                .expect("the state");
            let lease = runtime.lease_context(&moving).await;
            // While a kept database is removed, the tenant works on its own one.
            let runs = state.has_ended() || state == MoveState::Discarding;
            match lease {
                Ok(_) => assert!(runs, "a job ran in state {state}"),
                Err(Denied::Busy) => assert!(!runs, "a job waits in state {state}"),
                Err(_) => panic!("another refusal in state {state}"),
            }
            let lease = runtime.lease_context(&other).await;
            assert!(
                lease.is_ok(),
                "another tenant's job waited in state {state}"
            );
        }

        // Without an answer nothing says that the tenant stays where it is.
        conn.query("ALTER TABLE tenant_moves RENAME COLUMN kept TO lost")
            .statement()
            .await
            .expect("a broken journal");
        let lease = runtime.lease_context(&moving).await;
        assert!(matches!(lease, Err(Denied::Busy)), "ran without an answer");
    })
    .await;
    drop(app);
}
