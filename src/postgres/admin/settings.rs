//! What the PostgreSQL admin needs to know. It holds no credential: the administrator's login is
//! in the framework connection the application configures from its environment, or stored encrypted
//! by the Admin Console (`src/root_login.rs`).

use std::num::NonZeroU32;

use crate::backend::BackendResult;
use crate::domain::CentralDomains;
use crate::postgres::{PgRoleSettings, PostgresConnectionSettings};
use crate::root_login::{self, Family};

/// Settings of [`PostgresTenantAdmin`](super::PostgresTenantAdmin).
#[derive(Debug, Clone)]
pub struct PostgresAdminSettings {
    pub(super) central_connection: String,
    pub(super) central_database: String,
    pub(super) admin_connection: String,
    pub(super) database_prefix: String,
    pub(super) tenants: PostgresConnectionSettings,
    pub(super) roles: PgRoleSettings,
    pub(super) central_domains: CentralDomains,
}

impl PostgresAdminSettings {
    /// `central_connection` is the registered connection of the central tables (any engine) and
    /// `central_database` its database name. `admin_connection` is a registered PostgreSQL
    /// connection with typed options whose role has `CREATEDB` and `CREATEROLE`; it owns the
    /// tenant databases and runs their migrations. `tenants` are the settings tenant connections
    /// use. Tenant databases must start with `tenant_`.
    pub fn new(
        central_connection: impl Into<String>,
        central_database: impl Into<String>,
        admin_connection: impl Into<String>,
        tenants: PostgresConnectionSettings,
    ) -> Self {
        Self {
            central_connection: central_connection.into(),
            central_database: central_database.into(),
            admin_connection: admin_connection.into(),
            database_prefix: "tenant_".to_owned(),
            tenants,
            roles: PgRoleSettings::default(),
            central_domains: CentralDomains::default(),
        }
    }

    /// These settings for privileged work now: with the admin login that is stored in the Admin
    /// Console in place of `admin_connection`, or unchanged when none is stored. A stored login
    /// that cannot be used is an error (`src/root_login.rs`).
    pub(super) async fn with_stored_login(&self) -> BackendResult<Self> {
        let (central, configured) = (&self.central_connection, &self.admin_connection);
        let admin = root_login::admin_connection(Family::Postgres, central, configured).await?;
        Ok(Self {
            admin_connection: admin,
            ..self.clone()
        })
    }

    /// Another prefix every tenant database must start with.
    #[must_use]
    pub fn with_database_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.database_prefix = prefix.into();
        self
    }

    /// Caps the simultaneous connections of each tenant role.
    #[must_use]
    pub fn with_connection_limit(mut self, limit: NonZeroU32) -> Self {
        self.roles = self.roles.with_connection_limit(limit);
        self
    }

    /// The central domains, which `tenant:create` refuses as a tenant domain.
    #[must_use]
    pub fn with_central_domains(mut self, domains: CentralDomains) -> Self {
        self.central_domains = domains;
        self
    }
}
