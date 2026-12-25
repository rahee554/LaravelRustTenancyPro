//! Which tenants the console lists ([`ConsoleDirectory`]), and the default over the crate's own
//! central tables.

use laravel::db::{self, Driver, col};
use serde::Serialize;

use crate::backend::BoxFuture;
use crate::middleware::registered_engines;
use crate::pool::ConnectionEngine;

/// Most tenants the console lists; the rest are left out (the page says how many it shows).
const MAX_TENANTS: usize = 500;

/// The kind of database server behind a tenant, as the console groups them. MariaDB counts as
/// [`MySql`](Self::MySql); the page shows the server's own version text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum ConsoleEngine {
    /// One SQLite file per tenant.
    Sqlite,
    /// MySQL or MariaDB.
    MySql,
    /// PostgreSQL.
    Postgres,
}

impl ConsoleEngine {
    /// The name in the console's JSON: `sqlite`, `mysql` or `pgsql`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::MySql => "mysql",
            Self::Postgres => "pgsql",
        }
    }

    /// The engine behind a framework connection.
    pub(super) fn of(driver: Driver) -> Self {
        match driver {
            Driver::Sqlite => Self::Sqlite,
            Driver::Postgres => Self::Postgres,
            _ => Self::MySql,
        }
    }
}

impl From<ConnectionEngine> for ConsoleEngine {
    fn from(engine: ConnectionEngine) -> Self {
        match engine {
            ConnectionEngine::Sqlite => Self::Sqlite,
            ConnectionEngine::Postgres => Self::Postgres,
            ConnectionEngine::MySql | ConnectionEngine::MariaDb => Self::MySql,
        }
    }
}

impl Serialize for ConsoleEngine {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// One tenant as the console shows it. No credential belongs here: every field is sent to the page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConsoleTenant {
    /// The tenant id.
    pub id: String,
    /// A host name the application resolves to this tenant, without a port.
    pub host: String,
    /// The engine of its database.
    pub engine: ConsoleEngine,
    /// `active`, `inactive`, `suspended` or `blocked`.
    pub status: String,
    /// Its database name (never a path).
    pub database: String,
}

/// Lists the tenants the console shows and tests. The default reads the crate's central `tenants`
/// and `domains` tables; an application with a registry of its own implements this and passes it to
/// [`ConsoleOptions::with_directory`](super::ConsoleOptions::with_directory).
pub trait ConsoleDirectory: Send + Sync + 'static {
    /// Every tenant to show, in the order to show them.
    fn tenants(&self) -> BoxFuture<'_, laravel::Result<Vec<ConsoleTenant>>>;
}

/// The default [`ConsoleDirectory`]: the crate's central tables on the application's default
/// connection. Works on every engine, because it uses the framework's query builder.
#[derive(Clone, Copy, Debug, Default)]
pub struct CentralDirectory {
    engine: Option<ConsoleEngine>,
}

impl CentralDirectory {
    /// The engine of the tenants whose row names none. Without it the console uses the default of the
    /// registered [`TenantEngines`](crate::TenantEngines), and then the central connection's own
    /// engine.
    #[must_use]
    pub fn with_engine(mut self, engine: ConsoleEngine) -> Self {
        self.engine = Some(engine);
        self
    }

    async fn engine(&self, central: Driver) -> ConsoleEngine {
        if let Some(engine) = self.engine {
            return engine;
        }
        match registered_engines().await {
            Ok(Some(engines)) => engines.default_engine().kind().into(),
            _ => ConsoleEngine::of(central),
        }
    }
}

impl ConsoleDirectory for CentralDirectory {
    fn tenants(&self) -> BoxFuture<'_, laravel::Result<Vec<ConsoleTenant>>> {
        Box::pin(async move {
            let central = db::connection(&laravel::config().database.default)?;
            let default = self.engine(central.driver()).await;
            let mut rows = central
                .table("tenants")
                .select(["id", "status", "database", "db_engine"])
                .order_by(col("id").asc())
                .get::<(String, String, Option<String>, Option<String>)>()
                .await?;
            rows.truncate(MAX_TENANTS);
            let mut hosts = std::collections::HashMap::new();
            for (tenant, host) in central
                .table("domains")
                .select(["tenant_id", "domain"])
                .order_by(col("id").asc())
                .get::<(String, String)>()
                .await?
            {
                hosts.entry(tenant).or_insert(host);
            }
            rows.into_iter()
                .map(|(id, status, database, stored)| -> laravel::Result<_> {
                    let engine = match stored {
                        Some(name) => ConsoleEngine::from(name.parse::<ConnectionEngine>()?),
                        None => default,
                    };
                    Ok(ConsoleTenant {
                        host: hosts.get(&id).cloned().unwrap_or_default(),
                        database: database.unwrap_or_default(),
                        id,
                        status,
                        engine,
                    })
                })
                .collect::<laravel::Result<Vec<_>>>()
        })
    }
}
