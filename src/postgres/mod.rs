//! PostgreSQL tenant databases (feature `postgres`): connection, pool routing and a database
//! manager.
//!
//! | Concern | Item |
//! |---|---|
//! | Tenant connection | [`PostgresConnectionSettings::connection_config`]: typed `PostgresOptions`, default port 5432 |
//! | Pool and routing | [`route_postgres`]: the shared [`PoolBudget`](crate::PoolBudget), registered through a [`ConnectionRegistrar`] |
//! | Request middleware | [`PostgresTenantConnection`]: runs the request on `tenant:<id>` |
//! | Database per tenant | [`PostgresDatabaseManager`]: `CREATE`/`DROP DATABASE` under a required prefix |
//! | Identifiers | [`validate_pg_identifier`]: the crate allow-list plus PostgreSQL's rules |
//! | Role per tenant (opt in, ADR-0010) | [`PostgresDatabaseManager::create_tenant_role`]: a login role limited to its own database, password sent only as a SCRAM verifier |
//!
//! Everything reaches PostgreSQL through the framework's own driver (`laravel-rust` feature
//! `database-postgres`, `laravel-rust-core-0.4.0/src/config/database.rs:652-807`). Nothing here
//! falls back to the central connection: a request without a tenant, or with a tenant that is not
//! servable or whose settings are invalid, registers nothing and gets no connection name.
//!
//! Credentials: the tenant password is a [`Secret`](crate::Secret) until it is handed to the
//! driver options, whose `Debug` redacts it (`database.rs:794-807`); `ConnectionConfig`'s `Debug`
//! prints only `Postgres([redacted])` for the source (`database.rs:1178-1194`). No SQL text built
//! here holds a password.

mod connection;
mod endpoint;
mod identifier;
mod manager;
mod middleware;
mod retry;
mod role;
mod role_admin;
mod role_provision;
mod role_sql;
mod routing;
mod scram;
mod sql;

pub use connection::{PgConfigError, PostgresConnectionSettings};
pub use endpoint::{DEFAULT_PORT, split_pg_endpoint};
pub use identifier::{
    MAX_PG_IDENTIFIER_LEN, PG_RESERVED_DATABASES, PgIdentifierError, quoted_pg_identifier,
    validate_pg_identifier, validate_pg_role, validate_pg_schema,
};
pub use manager::PostgresDatabaseManager;
pub use middleware::PostgresTenantConnection;
pub use role::{PgRole, PgRoleSettings, ProvisionedRole, ROLE_PREFIX, tenant_role_name};
pub use routing::{ConnectionRegistrar, route_postgres};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_retry;
#[cfg(test)]
mod tests_roles;
#[cfg(test)]
mod tests_roles_drop;
#[cfg(test)]
mod tests_roles_verify;
#[cfg(test)]
mod tests_routing;
