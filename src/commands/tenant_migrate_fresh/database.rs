//! The framework side of `tenant:migrate-fresh`: the tenant's own connection, its identity, the
//! drop and the seeders.
//!
//! The drop is the framework's `drop_all`, the one `migrate:fresh` runs
//! (`laravel-rust-database-0.5.0/src/db/migrations/database.rs:11`): every view and table, on
//! PostgreSQL also the routines, types and sequences of the search path. MySQL stored routines
//! and events stay.

use std::collections::BTreeSet;

use laravel::config::database::ConnectionConfig;
use laravel::container::Inject;
use laravel::db::{self, Connection, Driver};

use crate::backend::{BackendError, BackendResult, BoxFuture, TenancyBackend};
use crate::commands::TenantModuleStore;
use crate::config::TenancyConfig;
use crate::identity::{MarkAction, admission};
use crate::middleware::{ConnectionSettings, TenantEngine, TenantEngines, registered_engines};
use crate::modules::TenantModules;
use crate::ops::fresh::{DatabaseIdentity, FreshDatabase};
use crate::ops::tenant_backup::{BackupEngine, ChooseEngine};
use crate::plan::Target;
use crate::pool::PoolLimits;
use crate::scope::TenantScope;
use crate::seeding::{ModuleSeeders, SeedLedger, SeedTarget, seed_modules};
use crate::tenant::{Tenant, TenantStatus};

fn fail(context: &str, cause: impl std::fmt::Display) -> BackendError {
    BackendError::new(format!("{context}: {cause}"))
}

struct Seeding {
    modules: Inject<dyn TenantModuleStore>,
    ledger: Inject<dyn SeedLedger>,
    seeders: Inject<ModuleSeeders>,
}

/// Opens a tenant's database on the engine it is served on (ADR-0012), with the schema and owner
/// login of the backup engine for PostgreSQL. A tenant that the backup engine is not for is refused.
pub(super) struct FrameworkDatabase {
    engine: Box<dyn ChooseEngine>,
    engines: Option<TenantEngines>,
    backend: Inject<dyn TenancyBackend>,
    seeding: Option<Seeding>,
}

impl FrameworkDatabase {
    pub(super) async fn new(
        engine: impl ChooseEngine + 'static,
        seed: bool,
    ) -> laravel::Result<Self> {
        let seeding = if seed {
            Some(Seeding {
                modules: laravel::resolve::<dyn TenantModuleStore>().await?,
                ledger: laravel::resolve::<dyn SeedLedger>().await?,
                seeders: laravel::resolve::<ModuleSeeders>().await?,
            })
        } else {
            None
        };
        Ok(Self {
            engine: Box::new(engine),
            engines: registered_engines().await?,
            backend: laravel::resolve::<dyn TenancyBackend>().await?,
            seeding,
        })
    }

    /// The engine the tenant is served on. The backup engine must be for the same one, and for
    /// SQLite the same folder, or the backup would hold other data than what is dropped. `None`:
    /// the application registered no engine for its tenants.
    fn served(
        &self,
        tenant: &Tenant,
        backup: &BackupEngine,
    ) -> BackendResult<Option<&TenantEngine>> {
        let served = match &self.engines {
            Some(engines) => Some(
                engines
                    .resolve(&tenant.database)
                    .map_err(|e| fail("refusing", e))?,
            ),
            None => None,
        };
        let on = served.map(TenantEngine::kind).or(tenant.database.engine);
        if let Some(on) = on.filter(|on| !backup.is_for(*on)) {
            return Err(BackendError::new(format!(
                "refusing: the tenant's database is on `{on}`, but the backup engine is {}",
                backup.name()
            )));
        }
        #[cfg(feature = "sqlite")]
        if let (BackupEngine::Sqlite(files), Some(served)) = (backup, served)
            && !TenantEngine::Sqlite(files.clone()).same_as(served)
        {
            return Err(BackendError::new(
                "refusing: the backup engine and the tenants use different SQLite folders",
            ));
        }
        Ok(served)
    }

    fn config(&self, tenant: &Tenant) -> BackendResult<ConnectionConfig> {
        let engine = self
            .engine
            .engine_for(&tenant.database)
            .map_err(|e| fail("refusing", e))?;
        let served = self.served(tenant, &engine)?;
        let tenancy = laravel::config()
            .get::<TenancyConfig>()
            .cloned()
            .unwrap_or_default();
        let settings = ConnectionSettings::from_config(&tenancy);
        let max = PoolLimits::from_config(&tenancy)
            .map_err(|e| fail("the pool settings are invalid", e))?
            .max_connections();
        let invalid = "the tenant database settings are invalid";
        match &engine {
            // MySQL is also what an application that registered nothing gets, so it needs the
            // registered engine; the other two are always chosen by the application.
            BackupEngine::MySql => served
                .ok_or_else(|| BackendError::new("no tenant database engine is registered"))?
                .connection_config(&settings, tenant, max)
                .map_err(|e| fail(invalid, e)),
            #[cfg(feature = "sqlite")]
            BackupEngine::Sqlite(files) => TenantEngine::Sqlite(files.clone())
                .connection_config(&settings, tenant, max)
                .map_err(|e| fail(invalid, e)),
            #[cfg(feature = "postgres")]
            BackupEngine::Postgres(pg) => {
                // Another schema than `public` may not be on the search path `drop_all` empties.
                if pg.schema() != "public" {
                    return Err(BackendError::new(
                        "PostgreSQL: tenant:migrate-fresh supports only the schema `public`",
                    ));
                }
                // With a role per tenant only the owner login may drop tables (ADR-0010).
                let target = pg
                    .owner_target(&tenant.database)
                    .unwrap_or_else(|| pg.tenant_target(&tenant.database));
                let login = Tenant {
                    database: target.db,
                    ..tenant.clone()
                };
                target
                    .settings
                    .connection_config(&login, max)
                    .map_err(|e| fail(invalid, e))
            }
        }
    }

    fn open(&self, tenant: &Tenant) -> BackendResult<Connection> {
        db::manager()
            .connect(self.config(tenant)?)
            .map_err(|e| fail("opening the tenant database failed", e))
    }
}

/// What `connection` really opens.
async fn identity(connection: &Connection) -> BackendResult<DatabaseIdentity> {
    let (engine, sql) = match connection.driver() {
        Driver::MySql | Driver::MariaDb => (Some("mysql"), "SELECT DATABASE()"),
        Driver::Postgres => (Some("postgres"), "SELECT current_database()"),
        Driver::Sqlite => (
            None,
            "SELECT file FROM pragma_database_list WHERE name = 'main'",
        ),
    };
    let name = connection
        .query(sql)
        .use_write_connection()
        .scalar::<String>()
        .await
        .map_err(|e| fail("asking the database for its name failed", e))?
        .ok_or_else(|| BackendError::new("the database did not say its name"))?;
    Ok(match engine {
        Some(engine) => DatabaseIdentity::Server { engine, name },
        // An in-memory database has an empty name, which equals no tenant file.
        None if name.is_empty() => DatabaseIdentity::File(name.into()),
        None => DatabaseIdentity::File(
            std::fs::canonicalize(&name)
                .map_err(|e| fail("resolving the database file failed", e.kind()))?,
        ),
    })
}

/// The ledger as if nothing was seeded: the data is gone, so every seeder runs again.
struct Unseeded<'l>(&'l dyn SeedLedger);

impl SeedLedger for Unseeded<'_> {
    fn seeded<'a>(&'a self, _: &'a str) -> BoxFuture<'a, BackendResult<BTreeSet<String>>> {
        Box::pin(async { Ok(BTreeSet::new()) })
    }

    fn record<'a>(&'a self, tenant: &'a str, module: &'a str) -> BoxFuture<'a, BackendResult<()>> {
        self.0.record(tenant, module)
    }
}

/// Removes the seeders' connection registration, also on an early return or a panic.
struct Registered(String);

impl Drop for Registered {
    fn drop(&mut self) {
        db::manager().remove_connection(&self.0);
    }
}

impl FreshDatabase for FrameworkDatabase {
    fn identify<'a>(
        &'a self,
        tenant: &'a Tenant,
    ) -> BoxFuture<'a, BackendResult<(DatabaseIdentity, DatabaseIdentity)>> {
        Box::pin(async move {
            // This runs before the backup and the drop. A backend that cannot work on this tenant
            // (MysqlTenancy on another engine) would leave its database empty, without migrations.
            let target = Target::Tenant(tenant.id.as_str().to_owned());
            self.backend
                .recorded_migrations(&target)
                .await
                .map_err(|e| fail("the backend cannot migrate this tenant", e))?;
            // The configured default keeps the central name when tenancy points the runtime
            // default at its fail-closed sentinel.
            let central = db::connection(&laravel::config().database.default)
                .map_err(|e| fail("the central database connection is unavailable", e))?;
            let central = identity(&central).await?;
            #[cfg(feature = "sqlite")]
            if let Ok(BackupEngine::Sqlite(files)) = self.engine.engine_for(&tenant.database) {
                let engine = TenantEngine::Sqlite(files);
                engine.ready(&tenant.id, &tenant.database.name).await;
            }
            let mark = self.backend.database_mark(&tenant.id, MarkAction::Read);
            admission::allowed(&mark.await?)?;
            let connection = self.open(tenant)?;
            let own = identity(&connection).await;
            connection.close().await;
            Ok((own?, central))
        })
    }

    fn drop_all<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let connection = self.open(tenant)?;
            let dropped = laravel_database::db::migrations::database::drop_all(&connection).await;
            connection.close().await;
            dropped.map_err(|e| fail("the database refused the drop", e))?;
            // The mark went with the tables; the migrations that follow ask for it.
            let mark = self.backend.database_mark(&tenant.id, MarkAction::Write);
            admission::created(&mark.await?)
        })
    }

    fn seed<'a>(&'a self, tenant: &'a Tenant) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            let Some(seeding) = &self.seeding else {
                return Err(BackendError::new("seeding was not set up"));
            };
            let stored = seeding
                .modules
                .stored(&tenant.id)
                .await?
                .ok_or_else(|| fail("tenant is unknown", &tenant.id))?;
            let enabled = TenantModules::from_selection(
                seeding.modules.catalog(),
                stored.iter().map(String::as_str),
            )
            .map_err(|e| fail("the tenant's modules do not match the catalog", e))?;
            let with_seeder: Vec<String> = enabled
                .keys()
                .filter(|key| seeding.seeders.has(key))
                .map(str::to_owned)
                .collect();
            // A scope is made only for a servable tenant, so that requests never run for a
            // suspended one. This is the operator rebuilding the tenant named on the command
            // line, which is normally suspended; the scope carries the id only.
            let scope = TenantScope::for_tenant(&Tenant {
                status: TenantStatus::Active,
                ..tenant.clone()
            })
            .map_err(|e| fail("no tenant scope", e))?;
            // A private name: neither the pool budget's nor `tenant:seed`'s.
            let name = format!("fresh:tenant:{}", tenant.id.as_str());
            db::manager().add_connection(name.as_str(), self.config(tenant)?);
            let _registered = Registered(name.clone());
            let target = SeedTarget::on_private_connection(scope, name);
            let ledger = Unseeded(&*seeding.ledger);
            let report = seed_modules(&ledger, &seeding.seeders, &target, &with_seeder).await?;
            Ok(report.seeded)
        })
    }
}
