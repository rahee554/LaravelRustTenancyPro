//! The production MySQL implementation of this crate's ports (feature `mysql`).
//!
//! | Port | Implementation |
//! |---|---|
//! | [`TenancyBackend`](crate::TenancyBackend) | [`MysqlBackend`]: central tables, per-database `migrations` tables, advisory-locked migration runs |
//! | [`TenantLoader`](crate::queue::TenantLoader) (registry, queue worker) | [`MysqlTenantLoader`] |
//! | [`TenantConnections`](crate::ops::backup::TenantConnections) (backup, restore) | [`MysqlTenantConnections`] |
//! | [`TenantAdmin`](crate::ops::admin::TenantAdmin) | [`MysqlTenantAdmin`]: create or drop a tenant, its database and, opt in, its limited user |
//! | [`ServerDirectory`](crate::commands::ServerDirectory) (`tenancy:server-*`) | [`MysqlTenantAdmin`]: default, admin and tenant servers, read only |
//! | [`SeedLedger`](crate::SeedLedger) | [`MysqlSeedLedger`] |
//! | [`TenantModuleStore`](crate::commands::TenantModuleStore) (`tenant:module:*`) | [`MysqlBackend`] |
//!
//! [`MysqlTenancy`] builds all of them and registers them in one call.
//!
//! Everything reaches MySQL through the framework's own `laravel::db` connections, so it must run
//! inside the application (a command, a request or `Application::scope`). The central schema is
//! the package's migrations (`tenants`, `domains`, `tenant_seed_ledger`, `tenant_modules`, and the
//! database-settings columns); the application registers them with
//! [`crate::migrations::register`].
//!
//! The central tables may name tenants on other engines (`tenants.db_engine`, ADR-0012). The loader
//! and the connection lookup read them all; the backend and the admin refuse to migrate, create or
//! drop anything that is not on MySQL or MariaDB.
//!
//! Credentials: tenant passwords are [`Secret`](crate::Secret)s end to end. No SQL text holds a
//! password, and nothing here logs one. See ADR-0005 for per-tenant database users.

mod account;
mod admin;
mod backend;
mod central;
mod engine;
mod ledger;
mod loader;
mod migrate;
mod modules;
mod row;
mod schema;
mod servers;
pub(crate) mod settings;
mod sql;
mod targets;
mod user;
mod wiring;

pub use account::{AccountError, DbHost, DbUser, MAX_USER_LEN, tenant_user_name, tenant_user_twin};
pub use admin::MysqlTenantAdmin;
pub use backend::MysqlBackend;
pub use ledger::MysqlSeedLedger;
pub use loader::{MysqlTenantConnections, MysqlTenantLoader};
pub use row::RowError;
pub use schema::central_schema;
pub use settings::{DbUserSettings, MysqlSettings, ServerDefaults, SettingsError};
pub use user::ProvisionedUser;
pub use wiring::MysqlTenancy;
