//! Database mode: where a tenant's data lives (task DBMODE-001, ADR-0006).
//!
//! A tenant is in exactly one explicit [`DatabaseMode`]:
//!
//! - [`Default`](DatabaseMode::Default): the tenant shares the application's main database, reached
//!   through one configured [`DefaultConnection`]. Every query on it must be row-scoped by a
//!   [`TenantScope`](crate::scope::TenantScope).
//! - [`Dedicated`](DatabaseMode::Dedicated): the tenant has its own database
//!   ([`TenantDatabase`]), reached through its own `tenant:<id>` connection. Preferred for isolation.
//!
//! The mode is stored, never inferred. [`DatabasePlacement::from_parts`] refuses a missing or unknown
//! mode, a dedicated tenant without a database, and a default tenant that also names a database.
//! [`resolve_target`] turns a placement into a [`ConnectionTarget`] and refuses default mode unless
//! the operator configured a default connection. No path here falls back from one mode to the
//! other, and `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` is not an input: it has no effect on this module.
//!
//! This module is framework-independent. It names connections; it opens none.

use std::fmt;
use std::str::FromStr;

use crate::tenant::{Tenant, TenantDatabase, TenantId};

/// Longest default connection name, in bytes.
const MAX_CONNECTION_NAME: usize = 64;

/// Why a placement or a connection target was refused. `Display` never repeats stored values; `UnknownMode` keeps a short, escaped copy of the stored mode for `Debug` only.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DatabaseModeError {
    /// The tenant record carries no mode. A mode is never guessed from the other columns.
    MissingMode,
    /// The stored mode is neither `default` nor `dedicated`.
    UnknownMode(String),
    /// The tenant is `dedicated` but has no database settings. It does not fall back to the default.
    MissingDedicatedDatabase,
    /// The tenant is `default` but also carries dedicated database settings: ambiguous, refused.
    ConflictingDatabase,
    /// The tenant is `default` but the operator configured no default connection.
    DefaultModeRefused,
    /// A default connection name must be `[A-Za-z0-9_-]{1,64}`, so it cannot equal `tenant:<id>`.
    InvalidConnectionName,
}

impl fmt::Display for DatabaseModeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingMode => "tenant has no database mode",
            Self::UnknownMode(_) => "tenant database mode is not `default` or `dedicated`",
            Self::MissingDedicatedDatabase => "dedicated tenant has no database settings",
            Self::ConflictingDatabase => "default-mode tenant also has dedicated database settings",
            Self::DefaultModeRefused => "default database mode is not enabled",
            Self::InvalidConnectionName => "invalid default connection name",
        })
    }
}

impl std::error::Error for DatabaseModeError {}

/// Where a tenant's data lives. The strings are the stored values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DatabaseMode {
    /// The shared main database, row-scoped by `TenantScope`.
    Default,
    /// The tenant's own database.
    Dedicated,
}

impl DatabaseMode {
    /// The stored text, `default` or `dedicated`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Dedicated => "dedicated",
        }
    }
}

impl fmt::Display for DatabaseMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DatabaseMode {
    type Err = DatabaseModeError;

    /// Exact, case-sensitive match, like `TenantStatus`: `Default` or ` default` is refused.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "default" => Ok(Self::Default),
            "dedicated" => Ok(Self::Dedicated),
            other => Err(DatabaseModeError::UnknownMode(
                other.chars().take(32).collect(),
            )),
        }
    }
}

/// The name of the application's main database connection (for example `mysql`), as configured by
/// the operator. It never contains `:`, so it cannot equal a `tenant:<id>` connection name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultConnection(String);

impl DefaultConnection {
    /// Validates a connection name: `[A-Za-z0-9_-]{1,64}`.
    pub fn new(name: impl Into<String>) -> Result<Self, DatabaseModeError> {
        let name = name.into();
        let valid = !name.is_empty()
            && name.len() <= MAX_CONNECTION_NAME
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if valid {
            Ok(Self(name))
        } else {
            Err(DatabaseModeError::InvalidConnectionName)
        }
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What the operator allows. Built explicitly: there is no `Default` implementation, so default
/// mode is never on by accident.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseModePolicy {
    default_connection: Option<DefaultConnection>,
}

impl DatabaseModePolicy {
    /// Only dedicated databases are served. A default-mode tenant is refused.
    pub fn dedicated_only() -> Self {
        Self {
            default_connection: None,
        }
    }

    /// Default-mode tenants use `connection`; dedicated tenants still use their own database.
    pub fn with_default(connection: DefaultConnection) -> Self {
        Self {
            default_connection: Some(connection),
        }
    }

    /// Whether the operator enabled default mode (R5).
    pub fn default_enabled(&self) -> bool {
        self.default_connection.is_some()
    }

    /// Checks that a tenant may be created or served in `mode` under this policy. `Dedicated` is
    /// always allowed; `Default` only when the operator enabled it.
    ///
    /// # Errors
    ///
    /// [`DatabaseModeError::DefaultModeRefused`] for `Default` while default mode is off.
    pub fn allows(&self, mode: DatabaseMode) -> Result<(), DatabaseModeError> {
        match mode {
            DatabaseMode::Dedicated => Ok(()),
            DatabaseMode::Default if self.default_enabled() => Ok(()),
            DatabaseMode::Default => Err(DatabaseModeError::DefaultModeRefused),
        }
    }
}

/// A tenant's stored placement: the mode and, for dedicated, the database settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabasePlacement {
    /// Shared main database.
    Default,
    /// Own database.
    Dedicated(TenantDatabase),
}

impl DatabasePlacement {
    /// Builds a placement from the stored `mode` text and the dedicated settings (if any). Every
    /// inconsistent pair is an error; nothing is defaulted.
    pub fn from_parts(
        mode: Option<&str>,
        dedicated: Option<TenantDatabase>,
    ) -> Result<Self, DatabaseModeError> {
        match (
            mode.ok_or(DatabaseModeError::MissingMode)?.parse()?,
            dedicated,
        ) {
            (DatabaseMode::Default, None) => Ok(Self::Default),
            (DatabaseMode::Default, Some(_)) => Err(DatabaseModeError::ConflictingDatabase),
            (DatabaseMode::Dedicated, Some(db)) => Ok(Self::Dedicated(db)),
            (DatabaseMode::Dedicated, None) => Err(DatabaseModeError::MissingDedicatedDatabase),
        }
    }

    /// The mode of this placement.
    pub fn mode(&self) -> DatabaseMode {
        match self {
            Self::Default => DatabaseMode::Default,
            Self::Dedicated(_) => DatabaseMode::Dedicated,
        }
    }
}

impl From<&Tenant> for DatabasePlacement {
    /// Dedicated, unless the tenant was made with [`Tenant::shared`].
    fn from(tenant: &Tenant) -> Self {
        if tenant.is_shared() {
            Self::Default
        } else {
            Self::Dedicated(tenant.database.clone())
        }
    }
}

/// The connection a tenant's queries must use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionTarget<'a> {
    /// The shared main connection. Queries must be row-scoped by `TenantScope`.
    Default {
        /// The configured default connection.
        connection: &'a DefaultConnection,
    },
    /// The tenant's own connection, `tenant:<id>`.
    Dedicated {
        /// The connection name.
        connection: String,
        /// Where and how to log in.
        database: &'a TenantDatabase,
    },
}

impl ConnectionTarget<'_> {
    /// The connection name queries run on.
    pub fn connection_name(&self) -> &str {
        match self {
            Self::Default { connection } => connection.as_str(),
            Self::Dedicated { connection, .. } => connection,
        }
    }

    /// Whether every query on this connection must carry a tenant row filter.
    #[must_use]
    pub fn requires_row_scope(&self) -> bool {
        matches!(self, Self::Default { .. })
    }
}

/// Resolves `placement` for `tenant` under `policy`. A default placement without a configured
/// default connection is refused; a dedicated placement never resolves to the default connection.
pub fn resolve_target<'a>(
    policy: &'a DatabaseModePolicy,
    tenant: &TenantId,
    placement: &'a DatabasePlacement,
) -> Result<ConnectionTarget<'a>, DatabaseModeError> {
    match placement {
        DatabasePlacement::Default => policy
            .default_connection
            .as_ref()
            .map(|connection| ConnectionTarget::Default { connection })
            .ok_or(DatabaseModeError::DefaultModeRefused),
        DatabasePlacement::Dedicated(database) => Ok(ConnectionTarget::Dedicated {
            connection: dedicated_connection_name(tenant),
            database,
        }),
    }
}

/// `tenant:<id>`, the same name `pool::tenant_connection_name` gives (pinned by a unit test).
fn dedicated_connection_name(tenant: &TenantId) -> String {
    format!("tenant:{}", tenant.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::tenant_connection_name;
    use crate::scope::scope_for_tests;

    #[test]
    fn dedicated_name_matches_the_pool_connection_name() {
        let scope = scope_for_tests("acme");
        assert_eq!(
            dedicated_connection_name(scope.tenant_id()),
            tenant_connection_name(&scope)
        );
    }
}
