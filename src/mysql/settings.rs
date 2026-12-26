//! Configuration of the MySQL backend.

use std::sync::Arc;

use crate::backend::BackendResult;
use crate::database::endpoint::split_endpoint;
use crate::database_mode::{DatabaseMode, DatabaseModePolicy};
use crate::domain::CentralDomains;
use crate::middleware::ConnectionSettings;
use crate::root_login::{self, Family};
use crate::secret::Secret;

use super::account::DbHost;

/// The database server tenants use unless their own row says otherwise. `host` may carry a port
/// (`host:3307`). The password is a [`Secret`].
#[derive(Debug, Clone)]
pub struct ServerDefaults {
    /// `host[:port]`.
    pub host: String,
    /// Login user for tenant databases that have no user of their own.
    pub username: String,
    /// Login password for the same.
    pub password: Secret,
}

/// Per-tenant database users (ISO-DBUSER-001, ADR-0005). Off by default: nothing changes until
/// `enabled` is set (`MysqlSettings::with_db_users`).
#[derive(Debug, Clone, Default)]
pub struct DbUserSettings {
    /// Create a limited user for each new tenant database. Default `false`.
    pub enabled: bool,
    /// The host part of the new accounts. Defaults to `localhost`; `%` only when set here.
    pub host: DbHost,
    /// Cap on the account's simultaneous connections. `None` or `0` leaves it unlimited.
    pub max_user_connections: Option<u32>,
}

/// Everything the MySQL backend needs to know. Build it with [`MysqlSettings::new`].
#[derive(Debug, Clone)]
pub struct MysqlSettings {
    /// Name of the registered framework connection to the central database.
    pub central_connection: String,
    /// Name of the central database. A tenant database must never equal it.
    pub central_database: String,
    /// Connection used for `CREATE DATABASE`, `CREATE USER` and `GRANT`. It needs those
    /// privileges. Defaults to the central connection. A login stored in the Admin Console
    /// (Databases, Root logins) is used in its place.
    pub admin_connection: String,
    /// Server defaults for tenants without their own host, user or password.
    pub server: ServerDefaults,
    /// Pool timeouts for tenant connections.
    pub connections: ConnectionSettings,
    /// Connections one tenant pool may open.
    pub tenant_max_connections: u32,
    /// What the operator allows (ADR-0006).
    pub policy: DatabaseModePolicy,
    /// The mode `tenant:create` gives a new tenant. Defaults to dedicated.
    pub new_tenant_mode: DatabaseMode,
    /// Per-tenant database users.
    pub db_users: DbUserSettings,
    /// The application's central domains. `tenant:create` refuses them as a tenant domain.
    pub central_domains: CentralDomains,
}

impl MysqlSettings {
    /// Settings for a dedicated-only deployment without per-tenant users.
    ///
    /// # Errors
    ///
    /// [`SettingsError`] when `server.host` is not a valid `host[:port]`.
    pub fn new(
        central_connection: impl Into<String>,
        central_database: impl Into<String>,
        server: ServerDefaults,
        connections: ConnectionSettings,
    ) -> Result<Self, SettingsError> {
        split_endpoint(&server.host).map_err(|_| SettingsError::InvalidServerHost)?;
        let central_connection = central_connection.into();
        Ok(Self {
            admin_connection: central_connection.clone(),
            central_connection,
            central_database: central_database.into(),
            server,
            connections,
            tenant_max_connections: 3,
            policy: DatabaseModePolicy::dedicated_only(),
            new_tenant_mode: DatabaseMode::Dedicated,
            db_users: DbUserSettings::default(),
            central_domains: CentralDomains::default(),
        })
    }

    /// The central domains, which `tenant:create` refuses as a tenant domain. Pass the same set
    /// the routes use.
    #[must_use]
    pub fn with_central_domains(mut self, domains: CentralDomains) -> Self {
        self.central_domains = domains;
        self
    }

    /// Uses a separate, privileged connection for DDL and account management.
    #[must_use]
    pub fn with_admin_connection(mut self, name: impl Into<String>) -> Self {
        self.admin_connection = name.into();
        self
    }

    /// Turns per-tenant database users on or off.
    #[must_use]
    pub fn with_db_users(mut self, settings: DbUserSettings) -> Self {
        self.db_users = settings;
        self
    }

    /// Sets the database mode policy and the mode new tenants get. `tenant:create` refuses a mode
    /// the policy does not allow.
    #[must_use]
    pub fn with_modes(mut self, policy: DatabaseModePolicy, new_tenant_mode: DatabaseMode) -> Self {
        self.policy = policy;
        self.new_tenant_mode = new_tenant_mode;
        self
    }

    /// Sets the connections one tenant pool may open (at least 1).
    #[must_use]
    pub fn with_tenant_max_connections(mut self, max: u32) -> Self {
        self.tenant_max_connections = max.max(1);
        self
    }
}

/// `settings` for privileged work now: with the admin login that is stored in the Admin Console in
/// place of `admin_connection`, or unchanged when none is stored. A stored login that cannot be
/// used is an error (`src/root_login.rs`).
pub(super) async fn with_stored_login(
    settings: &Arc<MysqlSettings>,
) -> BackendResult<Arc<MysqlSettings>> {
    let configured = &settings.admin_connection;
    let name =
        root_login::admin_connection(Family::MySql, &settings.central_connection, configured)
            .await?;
    if name == *configured {
        return Ok(settings.clone());
    }
    let mut own = MysqlSettings::clone(settings);
    own.admin_connection = name;
    Ok(Arc::new(own))
}

/// Why settings were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SettingsError {
    /// The default server host is not a valid `host[:port]`.
    InvalidServerHost,
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("default database server host is not a valid host or host:port")
    }
}

impl std::error::Error for SettingsError {}

/// Settings for unit tests: no database is involved.
#[cfg(test)]
pub(crate) fn test_settings() -> MysqlSettings {
    use laravel::time::ExactDuration;
    let server = ServerDefaults {
        host: "db.internal".into(),
        username: "app".into(),
        password: Secret::new("server-default-pw"),
    };
    let timeouts = ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    };
    MysqlSettings::new("mysql", "central_db", server, timeouts).expect("valid settings")
}
