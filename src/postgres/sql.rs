// Adapted from laravel-rust-tenancy, src/database/postgres.rs (`grant_if_role_exists`, the
// `CREATE`/`DROP`/`REVOKE` statements). MIT License, Copyright (c) 2026 Jonathan MacGregor; see
// references/laravel-rust-tenancy/LICENSE. Changed: names go through validate_pg_identifier and
// roles through validate_pg_role instead of being escaped.

//! SQL text for PostgreSQL tenant databases, built by pure functions.
//!
//! The framework runs a dynamic statement only when it is wrapped in `AssertSqlSafe`, so each
//! function here is the one place that earns that wrapper. Every name is validated first
//! ([`validate_pg_identifier`], [`validate_pg_role`]): none can hold a quote, `$`, backslash,
//! whitespace or control character, so nothing is escaped and no input can end a quoted name or
//! a dollar-quoted block. No statement holds a password.

use super::identifier::{
    PgIdentifierError, quoted_pg_identifier, validate_pg_identifier, validate_pg_role,
};

/// `CREATE DATABASE "name" TEMPLATE template0`. It fails when the database exists, so a tenant
/// never adopts a database it did not create. `template0` is the pristine template: objects,
/// grants or extensions someone added to `template1` are not copied into tenant databases. No
/// encoding or locale is given, so template0's (the cluster defaults from `initdb`) apply, which
/// is always compatible; any role with `CREATEDB` may copy it (`datistemplate`).
pub(crate) fn create_database(name: &str) -> Result<String, PgIdentifierError> {
    Ok(format!(
        "CREATE DATABASE {} TEMPLATE template0 ALLOW_CONNECTIONS false",
        quoted_pg_identifier(name)?
    ))
}

/// `ALTER DATABASE "name" WITH ALLOW_CONNECTIONS true CONNECTION LIMIT -1`: opens a database that
/// [`create_database`] made, once it is closed to `PUBLIC`.
pub(crate) fn open_database(name: &str) -> Result<String, PgIdentifierError> {
    Ok(format!(
        "ALTER DATABASE {} WITH ALLOW_CONNECTIONS true CONNECTION LIMIT -1",
        quoted_pg_identifier(name)?
    ))
}

/// `DROP DATABASE IF EXISTS "name" WITH (FORCE)` (PostgreSQL 13 or later): a retried drop
/// succeeds when the database is already gone, and the sessions the admin role may signal are
/// terminated.
pub(crate) fn drop_database(name: &str) -> Result<String, PgIdentifierError> {
    Ok(format!(
        "DROP DATABASE IF EXISTS {} WITH (FORCE)",
        quoted_pg_identifier(name)?
    ))
}

/// `REVOKE CONNECT, TEMPORARY ON DATABASE "name" FROM PUBLIC`. PostgreSQL lets every role connect
/// to a new database (`PUBLIC` holds `CONNECT` and `TEMPORARY`); this closes it.
pub(crate) fn revoke_public(name: &str) -> Result<String, PgIdentifierError> {
    Ok(format!(
        "REVOKE CONNECT, TEMPORARY ON DATABASE {} FROM PUBLIC",
        quoted_pg_identifier(name)?
    ))
}

/// The privileges [`grant_if_role_exists`] gives back to the tenant login role.
pub(crate) const CONNECT_PRIVILEGES: &str = "CONNECT, TEMPORARY";

/// A `DO` block granting [`CONNECT_PRIVILEGES`] on `database` to `role` if such a role exists. A
/// configured login is not always a role: a pooler such as Supavisor maps `postgres.<project>` to
/// `postgres`, which owns what it creates and needs no grant. Both names reach the server as
/// literals and are quoted there by `pg_catalog.format('%I')`.
///
/// The reference stripped the dollar tag from the role with one `replace` pass, which a nested tag
/// (`$tenancy_$tenancy_grant$grant$`) survives; here the role is validated instead, so it cannot
/// hold `$` or `'` at all.
pub(crate) fn grant_if_role_exists(
    database: &str,
    role: &str,
) -> Result<String, PgIdentifierError> {
    let database = validate_pg_identifier(database)?;
    let role = validate_pg_role(role)?;
    Ok(format!(
        "DO $tenancy_grant$ BEGIN IF EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = '{role}') THEN \
         EXECUTE pg_catalog.format('GRANT {CONNECT_PRIVILEGES} ON DATABASE %I TO %I', '{database}', '{role}'); \
         END IF; END $tenancy_grant$"
    ))
}

/// Whether a database named `name` exists. Bind the name as `$1`.
pub(crate) const DATABASE_EXISTS: &str =
    "SELECT 1::bigint FROM pg_catalog.pg_database WHERE datname = $1::text";
