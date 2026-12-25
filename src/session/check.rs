//! The session boot check (ADR-0004 section 9, check 3): classifies the session settings for
//! tenant isolation. Framework-independent; [`super::boot`] feeds it the framework's config.

/// The session driver, as far as tenant isolation is concerned. Mirrors the framework's
/// `config::session::Driver` without depending on it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SessionDriver {
    /// Rows in a `sessions` table.
    Database,
    /// The whole session in the encrypted cookie.
    Cookie,
    /// Files in one directory.
    File,
    /// Keys in one Redis database.
    Redis,
    /// Process memory.
    Memory,
    /// A store registered by the application or a package, by name.
    Custom(String),
}

/// The session settings the boot check reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSettings {
    /// `SESSION_DRIVER`.
    pub driver: SessionDriver,
    /// `SESSION_CONNECTION`: a fixed connection, or `None` for the default (tenant) connection.
    pub connection: Option<String>,
    /// `SESSION_TABLE`: the `database` driver's table. The framework accepts a schema-qualified
    /// name such as `app.sessions` (`laravel-rust-core-0.5.0/src/config/session.rs:39-43`).
    pub table: String,
    /// `SESSION_DOMAIN`: a cookie domain, or `None` to keep the cookie on one host.
    pub domain: Option<String>,
}

/// What the session check found. In strict mode `errors` stop the application from booting;
/// otherwise they are reported as warnings. `warnings` never stop it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionFindings {
    /// Settings that share sessions across tenants, or that cannot be shown not to.
    pub errors: Vec<String>,
    /// Refusals downgraded because strict mode is off.
    pub warnings: Vec<String>,
}

const FIXED_CONNECTION: &str = "SESSION_CONNECTION is set: every tenant's sessions would share one database. Unset it so the database driver uses the tenant connection";
const QUALIFIED_TABLE: &str = "SESSION_TABLE names a schema: every tenant's sessions would share that schema's table. Use an unqualified table name";
const COOKIE_DRIVER: &str = "SESSION_DRIVER=cookie (the framework default) cannot be revoked and is adopted across tenants; set SESSION_DRIVER=database";
const DOMAIN_SET: &str =
    "SESSION_DOMAIN is set: the session cookie would reach every tenant host; unset it";

fn shared_driver(name: &str) -> String {
    format!(
        "SESSION_DRIVER={name} stores every tenant's sessions in one place; set SESSION_DRIVER=database"
    )
}

fn custom_driver(name: &str) -> String {
    format!(
        "SESSION_DRIVER={name} is a custom store that laravel-rust-tenancy-pro cannot classify; set SESSION_DRIVER=database"
    )
}

/// Checks the session settings for tenant isolation (ADR-0004 section 9, check 3). The only
/// setting that passes is the `database` driver with no fixed connection, an unqualified table
/// and no cookie domain. Everything else is an error in strict mode and a warning otherwise,
/// including a custom driver, because it cannot be classified.
pub fn check(settings: &SessionSettings, strict: bool) -> SessionFindings {
    let mut refused = Vec::new();
    match &settings.driver {
        SessionDriver::Database => {
            if settings.connection.is_some() {
                refused.push(FIXED_CONNECTION.to_owned());
            }
            if settings.table.contains('.') {
                refused.push(QUALIFIED_TABLE.to_owned());
            }
        }
        SessionDriver::Cookie => refused.push(COOKIE_DRIVER.to_owned()),
        SessionDriver::File => refused.push(shared_driver("file")),
        SessionDriver::Redis => refused.push(shared_driver("redis")),
        SessionDriver::Memory => refused.push(shared_driver("memory")),
        SessionDriver::Custom(name) => refused.push(custom_driver(name)),
    }
    if settings.domain.is_some() {
        refused.push(DOMAIN_SET.to_owned());
    }
    let mut findings = SessionFindings::default();
    if strict {
        findings.errors = refused;
    } else {
        findings.warnings = refused;
    }
    findings
}
