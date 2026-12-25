//! What creates tenants and changes their domains: the `TenantAdmin` in the container (the MySQL
//! and PostgreSQL stacks and `TenancyModules::with_backend` register one), else the crate's own for applications whose tenants are SQLite files.

use laravel::container::Inject;

use crate::ops::admin::TenantAdmin;
use crate::optional::optional;

/// Shown when neither is there.
pub(crate) const NONE: &str = "This application's tenants cannot be changed here: it registers no \
    TenantAdmin, and its tenants are not SQLite files. `MysqlTenancy`, `PostgresTenancy` and `TenancyModules::with_backend` register one.";

pub(crate) enum TenantPort {
    /// The one the `tenant:*` commands use too.
    Registered(Inject<dyn TenantAdmin>),
    #[cfg(feature = "sqlite")]
    Sqlite(crate::sqlite::admin::SqliteTenantAdmin),
}

impl TenantPort {
    pub(crate) fn admin(&self) -> &dyn TenantAdmin {
        match self {
            Self::Registered(admin) => &**admin,
            #[cfg(feature = "sqlite")]
            Self::Sqlite(admin) => admin,
        }
    }

    /// Whether `tenant:create` and `tenant:drop` work in this application.
    pub(crate) const fn has_commands(&self) -> bool {
        matches!(self, Self::Registered(_))
    }
}

/// The application's port, or the crate's for SQLite.
pub(crate) async fn tenant_port() -> laravel::Result<Option<TenantPort>> {
    if let Some(admin) = optional::<dyn TenantAdmin>().await? {
        return Ok(Some(TenantPort::Registered(admin)));
    }
    sqlite().await
}

#[cfg(feature = "sqlite")]
async fn sqlite() -> laravel::Result<Option<TenantPort>> {
    use crate::backend::TenancyBackend;
    use crate::middleware::{TenantEngine, registered_engines};
    use crate::sqlite::admin::SqliteTenantAdmin;

    let engines = registered_engines()
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let Some(engines) = engines else {
        return Ok(None);
    };
    let TenantEngine::Sqlite(directory) = engines.default_engine() else {
        return Ok(None);
    };
    let Some(backend) = optional::<dyn TenancyBackend>().await? else {
        return Ok(None);
    };
    let admin = SqliteTenantAdmin::new(directory.clone(), backend);
    Ok(Some(TenantPort::Sqlite(admin)))
}

#[cfg(not(feature = "sqlite"))]
async fn sqlite() -> laravel::Result<Option<TenantPort>> {
    Ok(None)
}
