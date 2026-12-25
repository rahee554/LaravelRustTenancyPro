//! Reaches one tenant's database for the read pages, with a time limit, through the
//! application's own [`TenantLoader`] and the engine stored with the tenant (ADR-0012).

use std::time::Duration;

use crate::config::TenancyConfig;
use crate::inspect::{self, Structure, Unread};
use crate::middleware::{ConnectionSettings, registered_engines};
use crate::queue::TenantLoader;
use crate::tenant::TenantId;

/// How long one tenant database may take.
pub(crate) const LIMIT: Duration = Duration::from_secs(5);

/// Why there is no structure to show. No case carries a driver message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    /// The application registers no engine or loader, the loader does not know the tenant, or the
    /// tenant is stored on an engine the application has not configured.
    UnknownEngine,
    Unreachable,
    TooSlow,
}

impl Problem {
    /// The words a page shows.
    pub(crate) const fn words(self) -> &'static str {
        match self {
            Self::UnknownEngine => "The engine of this database is not known",
            Self::Unreachable => "The database did not answer",
            Self::TooSlow => "The database did not answer in time",
        }
    }
}

/// The structure of the tenant's database.
pub(crate) async fn look(id: &str) -> Result<Structure, Problem> {
    let id = TenantId::new(id).map_err(|_| Problem::UnknownEngine)?;
    let engines = registered_engines()
        .await
        .ok()
        .flatten()
        .ok_or(Problem::UnknownEngine)?;
    let loader = laravel::resolve::<dyn TenantLoader>()
        .await
        .map_err(|_| Problem::UnknownEngine)?;
    let tenant = match laravel::task::timeout(LIMIT, loader.load(&id)).await {
        Ok(Ok(Some(tenant))) => tenant,
        Ok(Ok(None)) => return Err(Problem::UnknownEngine),
        Ok(Err(_)) => return Err(Problem::Unreachable),
        Err(_) => return Err(Problem::TooSlow),
    };
    let engine = engines
        .resolve(&tenant.database)
        .map_err(|_| Problem::UnknownEngine)?;
    let config = laravel::config();
    let settings = ConnectionSettings::from_config(config.section::<TenancyConfig>());
    engine.ready(&tenant.id, &tenant.database.name).await;
    let connection = engine
        .connection_config(&settings, &tenant, 1)
        .map_err(|_| Problem::Unreachable)?;
    inspect::inspect(connection, LIMIT)
        .await
        .map_err(|unread| match unread {
            Unread::Unreachable => Problem::Unreachable,
            Unread::TooSlow => Problem::TooSlow,
        })
}
