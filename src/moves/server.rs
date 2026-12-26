//! What a database server must do for a move, and the servers an application registered.

use std::sync::Arc;

use laravel::config::database::ConnectionConfig;
#[cfg(any(feature = "mysql", feature = "postgres"))]
use laravel::container::Registrar;

use super::error::{MoveError, MoveResult};
use super::place::Place;
use crate::backend::{BackendResult, BoxFuture};
use crate::config::TenancyConfig;
use crate::middleware::{ConnectionSettings, TenantEngine, TenantEngines, registered_engines};
use crate::optional::optional;
use crate::pool::ConnectionEngine;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

/// A database a move makes. Its name holds random text, so nobody else has one of that name.
#[derive(Debug, Clone)]
pub(crate) struct NewDatabase {
    pub(crate) tenant: TenantId,
    pub(crate) name: DatabaseName,
    /// Goes into the mark on servers that can keep one.
    pub(crate) proof: i32,
}

/// One server (or directory) that holds tenant databases.
pub(crate) trait MoveServer: Send + Sync {
    /// This server with the admin login that is stored in the Admin Console now, for one move.
    /// `None`: it has no admin login.
    fn current(&self) -> BoxFuture<'_, BackendResult<Option<Arc<dyn MoveServer>>>> {
        Box::pin(async { Ok(None) })
    }

    /// The engine it runs.
    fn engine(&self) -> BackendResult<ConnectionEngine>;

    /// The start every database name must have there.
    fn prefix(&self) -> &str {
        ""
    }

    /// The place of `new` before it has a login.
    fn planned(&self, new: &NewDatabase) -> BackendResult<Place>;

    /// Asks the server, without changing anything, whether `new` can be made there.
    fn ready<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<()>>;

    /// Makes the empty database.
    fn create<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<()>>;

    /// The connection that migrates and fills it.
    fn filling(&self, new: &NewDatabase) -> BackendResult<ConnectionConfig>;

    /// Makes the tenant's own login where the server has one, and returns the columns for the
    /// tenant's record.
    fn login<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<Place>>;

    /// Removes a database no tenant's record names, with its login. One that is not there counts
    /// as removed.
    fn drop_new<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<()>>;

    /// Whether `place`, of this server's engine, is on this server.
    fn holds(&self, place: &Place) -> bool;

    /// The settings that open `place`.
    fn open(&self, place: &Place) -> BackendResult<TenantDatabase>;

    /// The administrator's connection to `place`, when the tenant's own login may not read or
    /// lock everything.
    fn reading(&self, _place: &Place) -> BackendResult<Option<ConnectionConfig>> {
        Ok(None)
    }

    /// Removes the kept database of `tenant` at `place`, with its login.
    fn drop_kept<'a>(
        &'a self,
        tenant: &'a TenantId,
        place: &'a Place,
    ) -> BoxFuture<'a, BackendResult<()>>;
}

/// The servers the stacks registered, the one for new tenants first.
#[derive(Default)]
pub(crate) struct MoveServers {
    servers: Vec<Arc<dyn MoveServer>>,
}

/// Adds a server.
#[cfg(any(feature = "mysql", feature = "postgres"))]
pub(crate) fn add_server(app: &mut Registrar, server: Arc<dyn MoveServer>) {
    app.builder::<MoveServers>().servers.push(server);
}

/// The servers of this application and the engines its requests use.
pub(super) struct Places {
    servers: Vec<Arc<dyn MoveServer>>,
    engines: TenantEngines,
    settings: ConnectionSettings,
}

fn unavailable(what: &str, error: &dyn std::fmt::Display) -> MoveError {
    MoveError::failed(format!("{what} cannot be used: {error}"))
}

impl Places {
    pub(super) async fn registered() -> MoveResult<Self> {
        let engines = registered_engines()
            .await
            .map_err(|e| MoveError::refused(e.to_string()))?
            .ok_or_else(|| MoveError::refused("no tenant database engine is registered"))?;
        let mut servers = optional::<MoveServers>()
            .await
            .map_err(|e| unavailable("the registered database servers", &e))?
            .map_or_else(Vec::new, |found| found.servers.clone());
        for server in &mut servers {
            if let Some(now) = server.current().await? {
                *server = now;
            }
        }
        #[cfg(feature = "sqlite")]
        if let Some(TenantEngine::Sqlite(directory)) = engines.get(ConnectionEngine::Sqlite) {
            servers.push(Arc::new(crate::sqlite::SqliteMoveServer::new(
                directory.clone(),
            )));
        }
        let config = laravel::config()
            .get::<TenancyConfig>()
            .cloned()
            .unwrap_or_default();
        Ok(Self {
            servers,
            engines,
            settings: ConnectionSettings::from_config(&config),
        })
    }

    /// The engine requests open `place` with.
    fn engine_of(&self, place: &Place) -> MoveResult<ConnectionEngine> {
        Ok(place.engine_or(self.engines.default_engine().kind())?)
    }

    fn served(&self, engine: ConnectionEngine) -> MoveResult<&TenantEngine> {
        self.engines.get(engine).ok_or_else(|| {
            MoveError::refused(format!(
                "this application is not configured for tenants on `{engine}` (TenantEngines)"
            ))
        })
    }

    /// The server a new database of `engine` is made on.
    pub(super) fn target(&self, engine: ConnectionEngine) -> MoveResult<&Arc<dyn MoveServer>> {
        self.served(engine)?;
        for server in &self.servers {
            if server.engine()? == engine {
                return Ok(server);
            }
        }
        Err(MoveError::refused(format!(
            "no server for new `{engine}` databases is registered (MysqlTenancy, PostgresTenancy \
             or MysqlTenancy::register_move_target)"
        )))
    }

    /// The server `place` is on.
    pub(super) fn server(
        &self,
        place: &Place,
    ) -> MoveResult<(ConnectionEngine, &Arc<dyn MoveServer>)> {
        let engine = self.engine_of(place)?;
        for server in &self.servers {
            // A server that cannot be asked is not this one: another may answer.
            if server.engine().is_ok_and(|found| found == engine) && server.holds(place) {
                return Ok((engine, server));
            }
        }
        Err(MoveError::refused(format!(
            "the tenant's `{engine}` database is on a server this application cannot administer"
        )))
    }

    pub(super) fn open(&self, place: &Place) -> MoveResult<TenantDatabase> {
        Ok(self.server(place)?.1.open(place)?)
    }

    /// The configuration requests open `place` with.
    pub(super) fn as_tenant(
        &self,
        tenant: &TenantId,
        place: &Place,
    ) -> MoveResult<(ConnectionEngine, ConnectionConfig)> {
        let engine = self.engine_of(place)?;
        let tenant = Tenant {
            id: tenant.clone(),
            status: TenantStatus::Active,
            database: self.open(place)?,
        };
        let config = self
            .served(engine)?
            .connection_config(&self.settings, &tenant, 1)
            .map_err(|e| unavailable("the tenant's database settings", &e))?;
        Ok((engine, config))
    }

    /// The configuration requests open a loaded tenant with.
    pub(super) fn as_loaded(
        &self,
        tenant: &Tenant,
    ) -> MoveResult<(ConnectionEngine, ConnectionConfig)> {
        let engine = self
            .engines
            .resolve(&tenant.database)
            .map_err(|e| MoveError::refused(e.to_string()))?;
        let config = engine
            .connection_config(&self.settings, tenant, 1)
            .map_err(|e| unavailable("the tenant's database settings", &e))?;
        Ok((engine.kind(), config))
    }

    /// The configuration that reads all of `place` and can lock it.
    pub(super) fn as_reader(
        &self,
        tenant: &TenantId,
        place: &Place,
    ) -> MoveResult<(ConnectionEngine, ConnectionConfig)> {
        let (engine, server) = self.server(place)?;
        match server.reading(place)? {
            Some(config) => Ok((engine, config)),
            None => self.as_tenant(tenant, place),
        }
    }
}
