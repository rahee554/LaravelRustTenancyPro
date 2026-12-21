//! Fail-closed default connection (security review M1, feature `laravel`).
//!
//! Outside a tenant scope the framework's default connection is the application's central
//! connection, so a query that forgot its scope would read or write central data. At boot the
//! provider points the default at [`NO_TENANT_CONNECTION`], a name no connection is registered
//! under. Inside a tenant scope `db::using_connection("tenant:<id>", ..)` overrides the default for
//! that task, so tenant code is unchanged. Outside one, every connection-free query
//! (`db::default_connection()`, `db::query!`, `db::table`, stores without a fixed connection)
//! fails with "database connection `tenancy-pro:no-tenant-scope` isn't defined" instead of reaching
//! the central pool.
//!
//! Framework facts (`laravel-rust-database-0.4.0/src/db.rs`, verified in the registry source):
//! - `DatabaseManager::set_default_connection` replaces the application-wide default name
//!   (`:314-317`); it does not touch `config().database.default`, which keeps the central name.
//! - `default_connection_name` reads the `using_connection` task-local first (`:321-323`).
//! - `connection` on an unregistered name is an error (`:386-397`); nothing opens.
//!
//! Central-by-design code names its connection explicitly (`MysqlSettings::central_connection`).
//! Applications do the same: `db::connection(&laravel::config().database.default)`, or
//! `migrate --database=<central>`.

use laravel::db::{Connection, DatabaseManager};

use crate::config::TenancyConfig;
use crate::scope::ScopeError;

/// The default connection name outside a tenant scope. Never registered: [`install`] refuses to
/// boot when an application registers it. The `tenant:` prefix is not used, so it cannot collide
/// with a tenant connection.
pub const NO_TENANT_CONNECTION: &str = "tenancy-pro:no-tenant-scope";

/// Whether code outside a tenant scope is refused. True unless
/// `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true`, which strict mode refuses at boot
/// ([`TenancyConfig::problems`]), so in strict mode this is always true once boot succeeds.
pub fn fails_closed(config: &TenancyConfig) -> bool {
    !config.allow_central_fallback
}

/// Points the application's default connection at [`NO_TENANT_CONNECTION`].
///
/// # Errors
///
/// A message when a connection is registered under [`NO_TENANT_CONNECTION`]: the default would
/// then resolve to a real database.
pub fn install(manager: &DatabaseManager) -> Result<(), String> {
    if manager
        .connection_names()
        .iter()
        .any(|name| name == NO_TENANT_CONNECTION)
    {
        return Err(format!(
            "the database connection name `{NO_TENANT_CONNECTION}` is reserved by tenancy and must not be registered"
        ));
    }
    manager.set_default_connection(NO_TENANT_CONNECTION);
    Ok(())
}

/// The connection the current task's queries use. Outside a tenant scope (the default is
/// [`NO_TENANT_CONNECTION`]) this is [`ScopeError::Missing`], never the central connection.
///
/// [`install`] runs once at boot, and later code can call `set_default_connection` again. So in
/// fail-closed mode (the tenancy section is missing, or [`fails_closed`]) every call also checks
/// that the application-wide default is still the sentinel, and refuses when it is not.
///
/// # Errors
///
/// [`ScopeError::Missing`] outside a tenant scope, or when the application-wide default was moved
/// off the sentinel in fail-closed mode (`error.downcast_ref::<ScopeError>()` finds it); the
/// framework's error when the default name is not registered.
///
/// # Panics
///
/// Panics outside an application context (`laravel::config()`), as `db::manager()` does.
pub fn scoped_connection(manager: &DatabaseManager) -> laravel::Result<Connection> {
    let name = manager.default_connection_name();
    if name == NO_TENANT_CONNECTION {
        return Err(ScopeError::Missing.into());
    }
    let fail_closed = laravel::config()
        .get::<TenancyConfig>()
        .is_none_or(fails_closed);
    if fail_closed && application_default(manager) != NO_TENANT_CONNECTION {
        return Err(ScopeError::Missing.into());
    }
    manager.connection(&name)
}

/// The application-wide default name, ignoring a surrounding `using_connection`. The framework
/// exposes only `default_connection_name`, which reads the `using_connection` Tokio task-local
/// first (`laravel-rust-database-0.4.0/src/db.rs:321-323`); the registry-only accessor is
/// `pub(crate)` (`:327`). On a plain OS thread no task-local is set, so `defaults::name` is `None`
/// (`laravel-rust-core-0.4.0/src/db/defaults.rs:16-28`) and the call returns the registry's default.
/// `DatabaseManager` is `Send + Sync` (container instances require it). A panicked thread yields an
/// empty name, which is refused.
fn application_default(manager: &DatabaseManager) -> String {
    std::thread::scope(|scope| scope.spawn(|| manager.default_connection_name()).join())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
