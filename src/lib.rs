//! laravel-rust-tenancy-pro: isolated database-per-tenant multitenancy for Laravel Rust.
//!
//! Each tenant can run a different set of ERP modules. Only the migrations and routes of the
//! modules a tenant has enabled apply to it.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod domain;
pub use domain::{CentralDomains, Domain, DomainError};

pub mod assignments;
#[cfg(feature = "laravel")]
pub mod module_backend;
#[cfg(feature = "laravel")]
pub mod module_file;
pub mod module_rules;
#[cfg(feature = "laravel")]
pub mod module_store;
pub mod module_types;
pub mod modules;
pub mod visibility;

#[cfg(feature = "laravel")]
pub use module_file::{AppModules, ModuleFileError};
pub use module_types::{TenantType, TenantTypes};
pub use modules::{CORE, ModuleCatalog, ModuleError, ModuleSpec, TenantModules};

#[cfg(feature = "laravel")]
pub mod laravel;
#[cfg(feature = "laravel")]
pub use laravel::{MigrationSetError, ModuleMigrations};

pub mod plan;

pub mod seeding;
pub use seeding::{ModuleSeeders, SeedLedger, SeedReport, SeedTarget, SeederFn};

pub mod backend;
pub mod ops;
pub mod pending;
pub use backend::{BackendError, TenancyBackend};
pub use ops::{CheckEntry, MigrateReport, OpsError};

#[cfg(test)]
mod fake_backend;
#[cfg(all(test, feature = "laravel"))]
mod memory_queue;
#[cfg(all(test, feature = "laravel"))]
mod test_migrations;

#[cfg(feature = "laravel")]
pub mod backups;
#[cfg(feature = "laravel")]
pub mod commands;
#[cfg(feature = "laravel")]
pub mod db_users;
#[cfg(feature = "laravel")]
pub mod errorlog;
#[cfg(feature = "laravel")]
pub mod moves;
#[cfg(feature = "mysql")]
pub mod mysql;
#[cfg(feature = "postgres")]
pub mod postgres;
#[cfg(feature = "laravel")]
pub mod rolling;
#[cfg(feature = "laravel")]
pub mod run_each;
#[cfg(feature = "laravel")]
pub mod servers;
// Written by the Admin Console, read by whatever makes and drops tenant databases.
#[cfg(any(feature = "mysql", feature = "postgres", feature = "admin-console"))]
#[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
mod root_login;
#[cfg(feature = "postgres")]
pub mod shared_database;
#[cfg(feature = "sqlite")]
pub mod sqlite;
#[cfg(feature = "laravel")]
pub mod syncing;
#[cfg(feature = "laravel")]
pub mod workflows;
pub use plan::{MigrationStatus, Target, migration_status, modules_to_seed};

#[cfg(feature = "laravel")]
pub mod config;
#[cfg(feature = "laravel")]
pub mod migrations;
#[cfg(feature = "laravel")]
mod optional;
#[cfg(feature = "laravel")]
pub mod provider;
#[cfg(feature = "laravel")]
mod request_path;
#[cfg(feature = "laravel")]
pub use provider::TenancyServiceProvider;

#[cfg(feature = "central-console")]
pub mod central_console;
#[cfg(feature = "central-console")]
pub use central_console::TenancyConsoleProvider;

#[cfg(feature = "admin-console")]
pub mod admin_console;
#[cfg(feature = "admin-console")]
pub use admin_console::TenancyAdminProvider;

pub mod database;
pub mod identifiers;
pub mod identity;
#[cfg(feature = "admin-console")]
pub(crate) mod inspect;
pub mod lifecycle;
pub mod logging;
pub mod scope;
pub mod secret;
#[cfg(feature = "laravel")]
pub mod tenancy;
pub mod tenant;
pub mod tenant_folder;
pub mod tenant_settings;
#[cfg(feature = "testing")]
pub mod testing;
#[cfg(feature = "laravel")]
pub mod transfer;
pub use secret::Secret;
pub use tenant::{DatabaseName, Tenant, TenantDatabase, TenantError, TenantId, TenantStatus};
pub use tenant_folder::TenantFolders;

pub mod database_mode;
pub use database_mode::{
    ConnectionTarget, DatabaseMode, DatabaseModeError, DatabaseModePolicy, DatabasePlacement,
    DefaultConnection, resolve_target,
};

pub mod registry;
pub use registry::{LoaderError, RegistryConfig, RegistryError, TenantRegistry};

pub mod maintenance;
pub use maintenance::{
    MaintenanceCache, MaintenanceScope, MaintenanceSnapshot, MaintenanceState, MaintenanceStore,
};

pub mod resolver;
pub use resolver::{
    OriginResolver, QueryResolver, RequestParts, ReservedNames, ResolveError, ResolverKind,
    ResolverOptions, SubdomainResolver, TenantKey, TenantResolver, build, build_trusted,
    build_with, tenant_response_headers,
};

pub mod pool;
pub use pool::{
    ConnectionEngine, ConnectionSink, PoolBudget, PoolError, PoolLease, PoolLimits,
    PoolLimitsError, PoolStats, UnknownEngine, tenant_connection_name,
};

pub mod middleware;
pub mod routes;
#[cfg(feature = "laravel")]
pub use middleware::{
    CentralMaintenance, ConnectionSettings, EngineError, TenantConnection, TenantEngine,
    TenantEngines, TenantThrottle, tenant_login_key,
};
pub use middleware::{RoutingError, TenantContext};
pub use routes::{HostKind, UniversalRule};

pub mod queue;

pub mod storage;

pub mod cache;

pub mod mail;

pub mod broadcasting;

pub mod session;

pub mod site;

pub mod handoff;
pub mod impersonation;
pub mod signed;
#[cfg(feature = "laravel")]
pub mod tenant_auth;
pub mod urls;

#[cfg(feature = "laravel")]
pub use session::TenantSessionGuard;
