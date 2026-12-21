//! laravel-rust-tenancy-pro: isolated database-per-tenant multitenancy for Laravel Rust.
//!
//! Each tenant can run a different set of ERP modules. Only the migrations and routes of the
//! modules a tenant has enabled apply to it. See `plan/DECISIONS.md`.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod domain;
pub use domain::{CentralDomains, Domain, DomainError};

pub mod assignments;
pub mod modules;
pub mod visibility;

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
pub use backend::{BackendError, TenancyBackend};
pub use ops::{CheckEntry, MigrateReport, OpsError};

#[cfg(test)]
mod fake_backend;
#[cfg(all(test, feature = "laravel"))]
mod memory_queue;

#[cfg(feature = "laravel")]
pub mod commands;
#[cfg(feature = "mysql")]
pub mod mysql;
#[cfg(feature = "postgres")]
pub mod postgres;
#[cfg(feature = "sqlite")]
pub mod sqlite;
pub use plan::{MigrationStatus, Target, migration_status, modules_to_seed};

#[cfg(feature = "laravel")]
pub mod config;
#[cfg(feature = "laravel")]
pub mod migrations;
#[cfg(feature = "laravel")]
pub mod provider;
#[cfg(feature = "laravel")]
pub use provider::TenancyServiceProvider;

#[cfg(feature = "central-console")]
pub mod central_console;
#[cfg(feature = "central-console")]
pub use central_console::TenancyConsoleProvider;

pub mod database;
pub mod identifiers;
pub mod lifecycle;
pub mod logging;
pub mod scope;
pub mod secret;
pub mod tenant;
pub mod tenant_settings;
pub use secret::Secret;
pub use tenant::{DatabaseName, Tenant, TenantDatabase, TenantError, TenantId, TenantStatus};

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
    OriginResolver, QueryResolver, RequestParts, ResolveError, ResolverKind, TenantKey,
    TenantResolver, build, build_trusted, tenant_response_headers,
};

pub mod pool;
pub use pool::{
    ConnectionEngine, ConnectionSink, PoolBudget, PoolError, PoolLease, PoolLimits,
    PoolLimitsError, PoolStats, tenant_connection_name,
};

pub mod middleware;
pub mod routes;
#[cfg(feature = "laravel")]
pub use middleware::{CentralMaintenance, ConnectionSettings, TenantConnection, TenantEngine};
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
pub use session::TenantSessionGuard;
