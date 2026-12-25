//! Puts the demo together: its configuration, the crate's own provider with the demo's registry,
//! and the tenants at the start.

use std::sync::Arc;

use laravel::config::Config;
use laravel::config::cache::{DatabaseStore, StoreConfig};
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::config::queue::{ConnectionConfig as QueueConnection, DatabaseQueue};
use laravel::container::Registrar;
use laravel::db;

use super::open::DemoState;
use super::registry::{DemoRegistry, central};
use super::roster::{CENTRAL_DATABASE, CONNECTION, Member, members};
use super::router::EngineRouter;
use super::settings::DemoSettings;
use super::{commands, mysql, schema, sqlite};
use crate::admin_console::CentralConnection;
use crate::backend::TenancyBackend;
use crate::central_console::directory::ConsoleEngine;
use crate::central_console::options::ConsoleOptions;
use crate::config::TenancyConfig;
use crate::maintenance::{MaintenanceCache, SqlMaintenanceStore};
use crate::middleware::InitializeTenancy;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::TenantConnections;
use crate::ops::delete::{DeletionSchedule, SqlDeletionSchedule};
use crate::queue::{TenantJobRuntime, TenantLoader};
use crate::request_path::CentralName;
use crate::resolver::{self, ResolverKind};
use crate::sqlite::SqliteDirectory;
use crate::tenant_folder::TenantFolders;
use crate::{
    ConnectionSettings, PoolBudget, PoolLimits, TenancyServiceProvider, TenantConnection,
    TenantRegistry,
};

#[cfg(not(feature = "postgres"))]
pub(super) const NO_POSTGRES: &str = "the crate was built without its `postgres` feature";

/// The header the crate's middleware names in `Vary`. The demo resolves a tenant by host only.
const TENANT_HEADER: &str = "X-Tenant";

/// Runs at once for the demo's page, which can start a whole grid of squares.
const JOBS: usize = 16;

/// Where the demo keeps its registry, below the application's folder.
const REGISTRY: &str = "storage/framework/tenancy-pro-demo";

/// What the demo adds to the application's configuration: sessions in the tenant's own database, and
/// a queue and a cache store in the demo's registry. The application's own entries stay. The admin
/// console works on that registry too: its tables and pages are the demo's, not the application's.
pub(in crate::central_console) fn configure(config: &mut Config) {
    config.set(CentralConnection(CONNECTION.to_owned()));
    config.session.driver = laravel::config::session::Driver::Database;
    config.session.connection = None;
    config.queue.connections.insert(
        CONNECTION.to_owned(),
        QueueConnection::Database(DatabaseQueue::new().connection(CONNECTION)),
    );
    let mut store = DatabaseStore::new();
    store.connection = Some(CONNECTION.to_owned());
    config
        .cache
        .stores
        .insert(CONNECTION.to_owned(), StoreConfig::Database(store));
}

/// The demo's state and the crate's provider set up for its tenants.
pub(super) fn tenancy(
    config: &Config,
    settings: DemoSettings,
) -> laravel::Result<(Arc<DemoState>, TenancyServiceProvider)> {
    let tenancy = config.get::<TenancyConfig>().cloned().unwrap_or_default();
    let fail = |e: String| laravel::Error::msg(format!("the tenancy demo could not start: {e}"));
    let folders = TenantFolders::of_application(&config.app.base_path);
    std::fs::create_dir_all(folders.base()).map_err(|e| fail(e.kind().to_string()))?;
    let base = std::path::absolute(folders.base()).map_err(|e| fail(e.kind().to_string()))?;
    let files = SqliteDirectory::new(&base).map_err(|e| fail(e.to_string()))?;
    let limits = PoolLimits::from_config(&tenancy).map_err(|e| fail(e.to_string()))?;
    let pools = PoolBudget::new(limits);
    let connection = ConnectionSettings::from_config(&tenancy);
    let connect = TenantConnection::new(pools.clone(), connection).with_sqlite_directory(files);
    let store = Arc::new(SqlMaintenanceStore::new(CONNECTION));
    let state = Arc::new(DemoState::new(
        settings,
        folders,
        connect.engine().clone(),
        connection,
        pools,
        TenantRegistry::new(tenancy.registry_config()),
        MaintenanceCache::with_default_ttl(store),
    ));
    let registry = Arc::new(DemoRegistry(state.clone()));
    let resolve = InitializeTenancy::from_config(
        resolver::build(ResolverKind::Domain, TENANT_HEADER),
        registry.clone(),
        registry,
        TENANT_HEADER,
        &tenancy,
    )
    .with_registry(state.registry.clone())
    .with_maintenance(state.maintenance.clone());
    let router = EngineRouter::new(state.clone(), connect.clone());
    let provider = TenancyServiceProvider::new()
        .with_http(resolve, connect)
        .with_connection_step(router);
    Ok((state, provider))
}

/// The console's options for the demo.
pub(super) fn options(state: &Arc<DemoState>) -> ConsoleOptions {
    ConsoleOptions::new()
        .with_directory(DemoRegistry(state.clone()))
        .with_probe_tables()
        .with_max_jobs(JOBS)
        .with_tenant_operations()
}

/// Registers the demo's services and command.
pub(super) fn register(app: &mut Registrar, state: &Arc<DemoState>) {
    let registry = Arc::new(DemoRegistry(state.clone()));
    let jobs = TenantJobRuntime::new(registry.clone(), state.pools.clone(), state.connection)
        .with_engine(state.sqlite.clone());
    app.instance_as::<dyn TenancyBackend>(registry.clone())
        .instance_as::<dyn TenantLoader>(registry.clone())
        .instance_as::<dyn TenantAdmin>(registry.clone())
        .instance_as::<dyn TenantConnections>(registry)
        .instance_as::<dyn DeletionSchedule>(Arc::new(SqlDeletionSchedule::new(CONNECTION)))
        .instance(CentralName(CONNECTION.to_owned()))
        .instance(state.registry.clone())
        .instance(jobs)
        .instance_as(state.clone());
    commands::register(app);
}

/// Two applications in one process (the tests) must not make the same files at the same time.
static STARTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Opens the registry and makes the tenants. A tenant that cannot be made is left out and the page
/// says why; only a registry that cannot be opened stops the start. A queue worker the console
/// started finds everything made and changes nothing.
pub(super) async fn boot(state: &Arc<DemoState>, worker: bool) -> laravel::Result<()> {
    let folder = laravel::config().app.base_path.join(REGISTRY);
    std::fs::create_dir_all(&folder)?;
    let options = SqliteOptions::new()
        .filename(folder.join(format!("{CENTRAL_DATABASE}.sqlite")))
        .create_if_missing(true);
    db::manager().add_connection(CONNECTION.to_owned(), ConnectionConfig::sqlite(options));
    if worker {
        return Ok(());
    }
    let _one_at_a_time = STARTING.lock().await;
    std::fs::write(folder.join(".gitignore"), "*\n")?;
    schema::run(&central()?, &schema::central()).await?;

    let mut made = Vec::new();
    let wanted = members(ConsoleEngine::Sqlite, state.settings.sqlite);
    let mut left_out = Vec::new();
    let asked = wanted.len();
    for member in wanted {
        match sqlite::make(state, &member).await {
            Ok(()) => made.push(member),
            Err(reason) => left_out.push(format!("{}: {reason}", member.id)),
        }
    }
    state.say(ConsoleEngine::Sqlite, said(asked, &left_out));
    made.extend(mysql_tenants(state).await);
    made.extend(postgres_tenants(state).await);
    record(&made).await
}

fn said(asked: usize, left_out: &[String]) -> String {
    let made = asked - left_out.len();
    match left_out.first() {
        None => format!("{made} tenants"),
        Some(first) => format!("{made} of {asked} tenants. {first}"),
    }
}

async fn mysql_tenants(state: &Arc<DemoState>) -> Vec<Member> {
    let engine = ConsoleEngine::MySql;
    let Some(server) = &state.settings.mysql else {
        state.say(engine, "no server: TP_MYSQL_ROOT_PASSWORD is not set");
        return Vec::new();
    };
    let admin = match mysql::admin(server) {
        Ok(admin) => admin,
        Err(reason) => {
            state.say(engine, reason);
            return Vec::new();
        }
    };
    let (mut made, mut left_out) = (Vec::new(), Vec::new());
    match mysql::is_mariadb(&admin).await {
        Ok(mariadb) => {
            let _ = state.mariadb.set(mariadb);
            for member in members(engine, 2) {
                match mysql::make(state, server, &admin, &member).await {
                    Ok(()) => made.push(member),
                    Err(reason) => left_out.push(format!("{}: {reason}", member.id)),
                }
            }
            state.say(engine, said(2, &left_out));
        }
        Err(reason) => state.say(engine, format!("the server did not answer: {reason}")),
    }
    admin.close().await;
    made
}

#[cfg(feature = "postgres")]
async fn postgres_tenants(state: &Arc<DemoState>) -> Vec<Member> {
    use super::postgres;
    let engine = ConsoleEngine::Postgres;
    let Some(server) = &state.settings.pgsql else {
        state.say(engine, "no server: TP_PG_ADMIN_PASSWORD is not set");
        return Vec::new();
    };
    let admin = match postgres::admin(server) {
        Ok(admin) => admin,
        Err(reason) => {
            state.say(engine, reason);
            return Vec::new();
        }
    };
    let (mut made, mut left_out) = (Vec::new(), Vec::new());
    for member in members(engine, 2) {
        match postgres::make(state, server, &admin, &member).await {
            Ok(()) => made.push(member),
            Err(reason) => left_out.push(format!("{}: {reason}", member.id)),
        }
    }
    state.say(engine, said(2, &left_out));
    admin.close().await;
    made
}

#[cfg(not(feature = "postgres"))]
async fn postgres_tenants(state: &Arc<DemoState>) -> Vec<Member> {
    state.say(ConsoleEngine::Postgres, NO_POSTGRES);
    Vec::new()
}

/// Makes the registry list exactly these tenants. One that is already there keeps its status, so a
/// tenant suspended on the page stays suspended.
async fn record(made: &[Member]) -> laravel::Result<()> {
    let conn = central()?;
    let known = conn.query("SELECT id FROM tenants").select().await?;
    for row in &known {
        let id: String = row.try_get("id")?;
        if !made.iter().any(|member| member.id.as_str() == id) {
            db::query!(conn, "DELETE FROM domains WHERE tenant_id = {id}")
                .delete()
                .await?;
            db::query!(conn, "DELETE FROM tenants WHERE id = {id}")
                .delete()
                .await?;
        }
    }
    for member in made {
        let (id, name, host) = (
            member.id.as_str(),
            member.database.as_str(),
            member.host.as_str(),
        );
        db::query!(conn, "INSERT OR IGNORE INTO tenants (id, name, database, status) VALUES ({id}, {id}, {name}, 'active')")
            .statement()
            .await?;
        db::query!(
            conn,
            "INSERT OR IGNORE INTO domains (domain, tenant_id) VALUES ({host}, {id})"
        )
        .statement()
        .await?;
    }
    Ok(())
}
