//! The demo's state, and connections to one of its tenants outside a request.

use std::sync::{Mutex, OnceLock};

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection};
use serde_json::{Value, json};

use super::roster::Member;
use super::settings::DemoSettings;
use crate::central_console::directory::ConsoleEngine;
use crate::central_console::state::lock;
use crate::maintenance::MaintenanceCache;
use crate::middleware::{ConnectionSettings, TenantEngine};
use crate::ops::tenant_backup::BackupEngine;
use crate::tenant::{Tenant, TenantDatabase, TenantStatus};
use crate::tenant_folder::TenantFolders;
use crate::{PoolBudget, Secret, TenantRegistry};

/// The demo of one application.
pub(in crate::central_console) struct DemoState {
    pub(super) settings: DemoSettings,
    pub(super) folders: TenantFolders,
    pub(super) sqlite: TenantEngine,
    pub(super) connection: ConnectionSettings,
    pub(super) pools: PoolBudget,
    pub(in crate::central_console) registry: TenantRegistry,
    pub(in crate::central_console) maintenance: MaintenanceCache,
    /// Whether the MySQL address answers as MariaDB. Known once the tenants there are made.
    pub(super) mariadb: OnceLock<bool>,
    /// What happened with each engine's tenants at the start.
    outcomes: Mutex<Vec<(ConsoleEngine, String)>>,
}

impl DemoState {
    pub(super) fn new(
        settings: DemoSettings,
        folders: TenantFolders,
        sqlite: TenantEngine,
        connection: ConnectionSettings,
        pools: PoolBudget,
        registry: TenantRegistry,
        maintenance: MaintenanceCache,
    ) -> Self {
        Self {
            settings,
            folders,
            sqlite,
            connection,
            pools,
            registry,
            maintenance,
            mariadb: OnceLock::new(),
            outcomes: Mutex::default(),
        }
    }

    pub(super) fn say(&self, engine: ConsoleEngine, outcome: impl Into<String>) {
        lock(&self.outcomes).push((engine, outcome.into()));
    }

    pub(super) fn outcomes(&self) -> Vec<Value> {
        lock(&self.outcomes)
            .iter()
            .map(|(engine, text)| json!({ "engine": engine, "outcome": text }))
            .collect()
    }

    /// The engine of the tenants at the MySQL address.
    pub(super) fn mysql_engine(&self) -> TenantEngine {
        match self.mariadb.get() {
            Some(true) => TenantEngine::MariaDb,
            _ => TenantEngine::MySql,
        }
    }

    /// Where a member's database is and how to log in to it, or `None` when its server is not
    /// configured. A SQLite tenant has no host, user or password: its file is found by its name.
    pub(super) fn database_of(&self, member: &Member) -> Option<TenantDatabase> {
        let name = member.database.clone();
        let server = match member.engine {
            ConsoleEngine::Sqlite => {
                return Some(TenantDatabase::new(
                    "127.0.0.1",
                    name,
                    "sqlite",
                    Secret::new(""),
                ));
            }
            ConsoleEngine::MySql => self.settings.mysql.as_ref()?,
            ConsoleEngine::Postgres => self.settings.pgsql.as_ref()?,
        };
        let login = member.database.as_str();
        let password = server.password_of(login);
        Some(TenantDatabase::new(server.address(), name, login, password))
    }

    fn config_of(&self, member: &Member) -> Result<ConnectionConfig, String> {
        let database = self
            .database_of(member)
            .ok_or("its database server is not configured")?;
        let tenant = Tenant {
            id: member.id.clone(),
            status: TenantStatus::Active,
            database,
        };
        let refused = |_| "its connection settings were refused".to_owned();
        match member.engine {
            ConsoleEngine::Sqlite => self
                .sqlite
                .connection_config(&self.connection, &tenant, 1)
                .map_err(refused),
            ConsoleEngine::MySql => self
                .mysql_engine()
                .connection_config(&self.connection, &tenant, 2)
                .map_err(refused),
            #[cfg(feature = "postgres")]
            ConsoleEngine::Postgres => super::postgres::settings(self.connection)
                .connection_config(&tenant, 2)
                .map_err(|_| "its connection settings were refused".to_owned()),
            #[cfg(not(feature = "postgres"))]
            ConsoleEngine::Postgres => Err(super::setup::NO_POSTGRES.to_owned()),
        }
    }

    /// How a member is backed up. `None` for an id that is no member.
    pub(in crate::central_console) fn backup_engine(
        &self,
        id: &str,
    ) -> Option<Result<BackupEngine, &'static str>> {
        Some(match super::roster::member(id)?.engine {
            ConsoleEngine::Sqlite => Ok(BackupEngine::from(&self.sqlite)),
            ConsoleEngine::MySql => Ok(BackupEngine::MySql),
            #[cfg(feature = "postgres")]
            ConsoleEngine::Postgres => Ok(BackupEngine::Postgres(super::postgres::backup(
                self.connection,
            ))),
            #[cfg(not(feature = "postgres"))]
            ConsoleEngine::Postgres => Err(super::setup::NO_POSTGRES),
        })
    }

    /// A connection of its own to a member's database. Close it after use.
    pub(super) fn open(&self, member: &Member) -> Result<Connection, String> {
        let config = self.config_of(member)?;
        db::manager().connect(config).map_err(|e| e.to_string())
    }
}
