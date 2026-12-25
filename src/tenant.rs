//! Tenant identity and lifecycle status (spec section 10).

use std::fmt;
use std::str::FromStr;

use crate::database::endpoint::{
    DEFAULT_PORT, EndpointError, POSTGRES_PORT, host_with_port, join_host_port, split_endpoint_or,
};
use crate::pool::ConnectionEngine;
use crate::secret::Secret;

/// Why a tenant id or database name was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TenantError {
    /// A tenant id must be `[a-z0-9][a-z0-9_-]{0,63}` and must not be a Windows device name
    /// (`con`, `nul`, `com1`, ...): ids name storage directories.
    InvalidId(String),
    /// A status string is not one of the four lifecycle values.
    UnknownStatus(String),
    /// A database name must be `[A-Za-z0-9_]{1,64}` (the PHP validator's rule, DatabaseNameValidator.php:22)
    /// and must not name a MySQL system schema ([`crate::identifiers::RESERVED_SCHEMAS`]).
    InvalidDatabaseName(String),
}

impl fmt::Display for TenantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId(id) => write!(f, "invalid tenant id `{}`", shown(id)),
            Self::UnknownStatus(s) => write!(f, "unknown tenant status `{}`", shown(s)),
            Self::InvalidDatabaseName(name) => {
                write!(f, "invalid tenant database name `{}`", shown(name))
            }
        }
    }
}

/// Longest part of a rejected value that an error message repeats.
const SHOWN_CHARS: usize = 64;

/// Rejected input as an error message shows it (SEC-001). The value can come from a client (the
/// tenant header), so control characters, quotes and non-ASCII text are escaped and the text is cut
/// after [`SHOWN_CHARS`] characters: a hostile value cannot forge log lines, emit terminal escapes or
/// flood a log. The variant keeps the raw value for code that needs it.
fn shown(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .take(SHOWN_CHARS)
        .flat_map(char::escape_default)
        .collect();
    if raw.chars().nth(SHOWN_CHARS).is_some() {
        out.push_str("...");
    }
    out
}

impl std::error::Error for TenantError {}

/// A stable tenant identifier. It never comes from a client without being looked up first.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TenantId(String);

impl TenantId {
    /// Validates a tenant id: `[a-z0-9][a-z0-9_-]{0,63}`, and not a Windows device name such as
    /// `con`, `nul` or `com1`. The id becomes a storage directory and a backup file name, and on a
    /// Windows host a device name opens a device instead (same rule as tenant storage paths).
    pub fn new(id: impl Into<String>) -> Result<Self, TenantError> {
        let id = id.into();
        let valid = !id.is_empty()
            && id.len() <= 64
            && id.as_bytes()[0].is_ascii_alphanumeric()
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
            && !crate::storage::path::is_reserved_name(&id);
        if valid {
            Ok(Self(id))
        } else {
            Err(TenantError::InvalidId(id))
        }
    }

    /// The id as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TenantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A tenant's database name. Validated before it reaches any DDL or connection string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseName(String);

impl DatabaseName {
    /// Validates a database name with [`crate::identifiers::validate_identifier`], the one rule
    /// for every identifier that reaches SQL text.
    pub fn new(name: impl Into<String>) -> Result<Self, TenantError> {
        let name = name.into();
        if crate::identifiers::validate_identifier(&name).is_ok() {
            Ok(Self(name))
        } else {
            Err(TenantError::InvalidDatabaseName(name))
        }
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Lifecycle status. The strings match the PHP `tenants.status` enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TenantStatus {
    /// Serves requests.
    Active,
    /// Exists but serves nothing. Used before a tenant is switched on.
    Inactive,
    /// Temporarily blocked by an operator. Serves nothing.
    Suspended,
    /// Blocked for a policy reason. Serves nothing.
    Blocked,
}

impl TenantStatus {
    /// Whether requests for this tenant are served.
    pub fn is_servable(self) -> bool {
        matches!(self, Self::Active)
    }
}

impl FromStr for TenantStatus {
    type Err = TenantError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "active" => Ok(Self::Active),
            "inactive" => Ok(Self::Inactive),
            "suspended" => Ok(Self::Suspended),
            "blocked" => Ok(Self::Blocked),
            other => Err(TenantError::UnknownStatus(other.to_owned())),
        }
    }
}

/// Where a tenant's database is and how to log in to it. The password is a [`Secret`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TenantDatabase {
    /// Database server host.
    pub host: String,
    /// Database name.
    pub name: DatabaseName,
    /// Login user. Not validated here: it goes to the driver as a connection option, never into
    /// SQL text. Any code that splices it into SQL (for example `CREATE USER` or `GRANT`) must
    /// validate or bind it first (`docs/SECURITY.md`, decision D-SEC-1).
    pub username: String,
    /// Login password. Redacted in `Debug`.
    pub password: Secret,
    /// The engine this database is on, as stored with the tenant (`tenants.db_engine`). `None`
    /// means the application's default engine. An application that has not configured the named
    /// engine refuses the tenant; it never opens it on another one (ADR-0012).
    pub engine: Option<ConnectionEngine>,
}

impl TenantDatabase {
    /// A tenant database on the application's default engine and the engine's default port.
    pub fn new(
        host: impl Into<String>,
        name: DatabaseName,
        username: impl Into<String>,
        password: Secret,
    ) -> Self {
        Self {
            host: host.into(),
            name,
            username: username.into(),
            password,
            engine: None,
        }
    }

    /// Puts the database on `engine`, whatever the application's default is. Call it before
    /// [`with_port`](Self::with_port).
    #[must_use]
    pub fn on_engine(mut self, engine: ConnectionEngine) -> Self {
        self.engine = Some(engine);
        self
    }

    /// Sets the port. [`host`](Self::host) holds `host[:port]`, so this rewrites it; the default
    /// port 3306 is written as no port, except on PostgreSQL, where no port means 5432. Fails when
    /// `host` already carries a port or is invalid.
    pub fn with_port(mut self, port: u16) -> Result<Self, EndpointError> {
        self.host = if self.engine == Some(ConnectionEngine::Postgres) {
            host_with_port(&self.host, port)?
        } else {
            join_host_port(&self.host, port)?
        };
        Ok(self)
    }

    /// The bare host and the port, split from [`host`](Self::host). When the host text has no port
    /// it is 5432 for a tenant stored on PostgreSQL and 3306 for every other. Tools that take
    /// `--host` and `--port` separately must use this, never the raw `host` field.
    pub fn endpoint(&self) -> Result<(&str, u16), EndpointError> {
        let default = match self.engine {
            Some(ConnectionEngine::Postgres) => POSTGRES_PORT,
            _ => DEFAULT_PORT,
        };
        split_endpoint_or(&self.host, default)
    }

    /// The port of [`endpoint`](Self::endpoint). `None` when the host text is invalid.
    pub fn port(&self) -> Option<u16> {
        self.endpoint().ok().map(|(_, port)| port)
    }
}

/// A tenant as the registry knows it: identity, status, and database location.
///
/// The fields are public so a loader can build the value it returns. A hand-built `Tenant` is not
/// proof that the tenant was resolved: it cannot produce a [`TenantScope`](crate::scope::TenantScope),
/// because `TenantScope::for_tenant` and `TenantContext::new` are crate-private. Only the
/// resolution path (`resolve_request`, `restore_tenant`) wraps a loaded tenant in a context, and
/// the loader passed to it is the application's trusted registry (see `crate::scope`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tenant {
    /// Stable id.
    pub id: TenantId,
    /// Current lifecycle status.
    pub status: TenantStatus,
    /// Where the tenant's data lives. Unusable for a [`shared`](Self::shared) tenant.
    pub database: TenantDatabase,
}

impl Tenant {
    /// A tenant without a database of its own: its rows are in the shared database (ADR-0014).
    ///
    /// Its `database` has no host, no name and no login, so no engine can open it and no statement
    /// can name it: code that knows only databases per tenant refuses this tenant.
    pub fn shared(id: TenantId, status: TenantStatus) -> Self {
        let database = TenantDatabase::new("", DatabaseName(String::new()), "", Secret::new(""));
        Self {
            id,
            status,
            database,
        }
    }

    /// Whether the tenant is in the shared database. Only [`shared`](Self::shared) makes an empty
    /// database name; [`DatabaseName::new`] refuses it.
    pub fn is_shared(&self) -> bool {
        self.database.name.as_str().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only `Tenant::shared` makes a shared tenant, and it holds nothing that could be opened.
    #[test]
    fn a_shared_tenant_has_no_database_that_could_be_opened() {
        for status in [
            TenantStatus::Active,
            TenantStatus::Inactive,
            TenantStatus::Suspended,
            TenantStatus::Blocked,
        ] {
            let mut tenant = Tenant::shared(TenantId::new("acme").unwrap(), status);
            assert!(tenant.is_shared());
            assert_eq!(tenant.status, status);
            assert!(tenant.database.endpoint().is_err(), "no host");
            assert!(tenant.database.username.is_empty());
            assert!(DatabaseName::new(tenant.database.name.as_str()).is_err());
            tenant.database.name = DatabaseName::new("tenant_acme").unwrap();
            assert!(!tenant.is_shared());
        }
    }

    #[test]
    fn tenant_ids_are_validated() {
        assert!(TenantId::new("tenant1").is_ok());
        assert!(TenantId::new("acme-clothing_2").is_ok());
        assert!(TenantId::new("a".repeat(64)).is_ok());
        for bad in ["", "Tenant1", "-x", "_x", "a b", "ten\u{e4}nt", "a/../b"] {
            assert_eq!(
                TenantId::new(bad),
                Err(TenantError::InvalidId(bad.to_owned()))
            );
        }
        let long = "a".repeat(65);
        assert_eq!(
            TenantId::new(long.clone()),
            Err(TenantError::InvalidId(long))
        );
    }

    #[test]
    fn tenant_ids_refuse_windows_device_names() {
        for bad in ["con", "prn", "aux", "nul", "com1", "com9", "lpt1", "lpt0"] {
            assert_eq!(
                TenantId::new(bad),
                Err(TenantError::InvalidId(bad.to_owned()))
            );
        }
        for ok in [
            "con1",
            "console",
            "nul-tenant",
            "com10",
            "lpt",
            "acom1",
            "com_1",
        ] {
            assert!(TenantId::new(ok).is_ok(), "{ok} should be valid");
        }
    }

    #[test]
    fn status_strings_match_php_enum() {
        assert_eq!(
            "active".parse::<TenantStatus>().unwrap(),
            TenantStatus::Active
        );
        assert_eq!(
            "inactive".parse::<TenantStatus>().unwrap(),
            TenantStatus::Inactive
        );
        assert_eq!(
            "suspended".parse::<TenantStatus>().unwrap(),
            TenantStatus::Suspended
        );
        assert_eq!(
            "blocked".parse::<TenantStatus>().unwrap(),
            TenantStatus::Blocked
        );
        for bad in [
            "deleted", "Active", "ACTIVE", " active", "active ", "active\n", "",
        ] {
            assert_eq!(
                bad.parse::<TenantStatus>(),
                Err(TenantError::UnknownStatus(bad.to_owned()))
            );
        }
    }

    #[test]
    fn only_active_tenants_are_servable() {
        assert!(TenantStatus::Active.is_servable());
        assert!(!TenantStatus::Inactive.is_servable());
        assert!(!TenantStatus::Suspended.is_servable());
        assert!(!TenantStatus::Blocked.is_servable());
    }

    #[test]
    fn database_names_reject_injection() {
        assert!(DatabaseName::new("tenant_1").is_ok());
        assert!(DatabaseName::new("tenant-1").is_err());
        assert!(DatabaseName::new("x; DROP DATABASE mysql").is_err());
        assert!(DatabaseName::new("").is_err());
        assert!(DatabaseName::new("a".repeat(65)).is_err());
    }

    #[test]
    fn database_names_reject_mysql_system_schemas() {
        for reserved in ["mysql", "SYS", "information_schema"] {
            assert_eq!(
                DatabaseName::new(reserved),
                Err(TenantError::InvalidDatabaseName(reserved.to_owned()))
            );
        }
    }

    #[test]
    fn tenant_error_display_escapes_and_truncates_hostile_input() {
        let hostile = "x\r\n[ERROR] forged\u{1b}[31m\0";
        for err in [
            TenantId::new(hostile).unwrap_err(),
            DatabaseName::new(hostile).unwrap_err(),
            hostile.parse::<TenantStatus>().unwrap_err(),
        ] {
            let text = err.to_string();
            for raw in ['\r', '\n', '\u{1b}', '\0'] {
                assert!(!text.contains(raw), "{text:?} contains {raw:?}");
            }
            assert!(text.contains("\\r\\n"), "{text:?}");
        }
        let long = TenantId::new("A".repeat(10_000)).unwrap_err().to_string();
        assert!(long.len() < 120, "message is {} bytes", long.len());
        assert!(long.ends_with("...`"));
    }

    #[test]
    fn database_endpoint_splits_host_and_port_with_default_3306() {
        let db = |host: &str| {
            TenantDatabase::new(host, DatabaseName::new("t").unwrap(), "u", Secret::new("p"))
        };
        assert_eq!(db("h").endpoint(), Ok(("h", 3306)));
        assert_eq!(db("h:3307").endpoint(), Ok(("h", 3307)));
        assert_eq!(db("h").with_port(3307).unwrap().host, "h:3307");
        assert_eq!(db("h").with_port(3306).unwrap().host, "h");
        assert!(db("h:1").with_port(2).is_err());
        assert_eq!(db("h:3307").port(), Some(3307));
        assert_eq!(db("-h").port(), None);
    }

    #[test]
    fn a_postgres_tenant_never_gets_the_mysql_port() {
        let db = |host: &str| {
            TenantDatabase::new(host, DatabaseName::new("t").unwrap(), "u", Secret::new("p"))
                .on_engine(ConnectionEngine::Postgres)
        };
        assert_eq!(db("h").endpoint(), Ok(("h", 5432)));
        for port in [1, 3306, 5432, 65535] {
            let set = db("h").with_port(port).unwrap();
            assert_eq!(set.endpoint(), Ok(("h", port)));
        }
    }

    #[test]
    fn tenant_debug_output_hides_the_password() {
        let tenant = Tenant {
            id: TenantId::new("tenant1").unwrap(),
            status: TenantStatus::Active,
            database: TenantDatabase {
                host: "127.0.0.1".into(),
                name: DatabaseName::new("tenant_1").unwrap(),
                username: "app".into(),
                password: Secret::new("pw-should-not-appear"),
                engine: None,
            },
        };
        assert!(!format!("{tenant:?}").contains("pw-should-not-appear"));
        let pretty = format!("{tenant:#?}");
        assert!(!pretty.contains("pw-should-not-appear"));
        assert!(pretty.contains("[redacted]"));
    }
}
