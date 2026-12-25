//! Why shared-database mode refused to work.

use std::fmt;

use laravel::db::Driver;

/// Why a tenant was not served from the shared database. Nothing was run for the tenant then.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SharedDatabaseError {
    /// The tenant has its own database. Rows of it that are still in the shared one are old.
    NotShared,
    /// The connection is not PostgreSQL, the only supported engine with row-level security.
    Engine(Driver),
    /// The connection has a `read` endpoint. It may log in as somebody else, and only the login of
    /// the writer is checked.
    ReadEndpoint,
    /// The login is a superuser or has `BYPASSRLS`: the server would show it every row.
    BypassLogin,
    /// The connection is already set to another tenant, or is inside a transaction without one.
    OtherTenant,
    /// The database is not safe to serve. One line for each problem, for the operator.
    NotProtected(Vec<String>),
}

impl fmt::Display for SharedDatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotShared => f.write_str(
                "the tenant has its own database, so it is not served from the shared one",
            ),
            Self::Engine(driver) => write!(
                f,
                "shared-database mode needs PostgreSQL; {driver} has no row-level security. \
                 Give each tenant its own database there"
            ),
            Self::ReadEndpoint => f.write_str(
                "the shared database connection has a separate `read` endpoint, whose login is not \
                 checked and could bypass row-level security; remove `read` from this connection",
            ),
            Self::BypassLogin => f.write_str(
                "the shared database login can bypass row-level security; use a login without \
                 SUPERUSER and BYPASSRLS",
            ),
            Self::OtherTenant => f.write_str(
                "the shared database connection is already in use for another tenant or without one",
            ),
            Self::NotProtected(problems) => {
                write!(f, "the shared database is not safe: {}", problems.join("; "))
            }
        }
    }
}

impl std::error::Error for SharedDatabaseError {}

/// Refuses every engine but PostgreSQL.
pub(super) fn postgres_only(driver: Driver) -> Result<(), SharedDatabaseError> {
    match driver {
        Driver::Postgres => Ok(()),
        Driver::MySql | Driver::MariaDb | Driver::Sqlite => {
            Err(SharedDatabaseError::Engine(driver))
        }
    }
}

/// Reads the answer of [`ENTER`](super::sql::ENTER). Anything but the tenant that was asked for is
/// a refusal.
pub(super) fn entered(answer: Option<&str>, tenant: &str) -> Result<(), SharedDatabaseError> {
    match answer {
        Some("bypass") => Err(SharedDatabaseError::BypassLogin),
        Some(answer) if answer.strip_prefix("ok:") == Some(tenant) => Ok(()),
        _ => Err(SharedDatabaseError::OtherTenant),
    }
}
