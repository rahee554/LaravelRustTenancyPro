//! PostgreSQL identifier rules, on top of the crate's single allow-list
//! ([`crate::identifiers::validate_identifier`], SEC-001).
//!
//! A database name reaches `CREATE DATABASE`, `DROP DATABASE` and `REVOKE ... ON DATABASE` as
//! spliced text, so it must first pass the same `[A-Za-z0-9_]{1,64}` rule MySQL names pass. On top
//! of it, PostgreSQL truncates identifiers to 63 bytes (`NAMEDATALEN - 1`), so a 64-byte name would
//! silently name another database: it is refused. The maintenance database `postgres` and the
//! templates `template0` and `template1` are refused in any letter case.

use std::fmt;

use crate::identifiers::{IdentifierError, validate_identifier};

/// PostgreSQL's identifier limit in bytes (`NAMEDATALEN - 1`).
pub const MAX_PG_IDENTIFIER_LEN: usize = 63;

/// Databases every PostgreSQL server has. No tenant database may name one.
pub const PG_RESERVED_DATABASES: [&str; 3] = ["postgres", "template0", "template1"];

/// Why a PostgreSQL identifier was refused. The message never repeats the rejected text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PgIdentifierError {
    /// The crate allow-list refused it (empty, too long, a character outside `[A-Za-z0-9_]`, or a
    /// MySQL system schema).
    Invalid(IdentifierError),
    /// Longer than [`MAX_PG_IDENTIFIER_LEN`] bytes. Carries the length.
    TooLong(usize),
    /// Names one of [`PG_RESERVED_DATABASES`].
    Reserved,
    /// A schema name that is `information_schema` or starts with `pg_` (PostgreSQL reserves both
    /// for system schemas such as `pg_catalog`), in any letter case.
    ReservedSchema,
    /// A role name with a character outside `[A-Za-z0-9_.-]`, empty, or too long.
    InvalidRole,
}

impl fmt::Display for PgIdentifierError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(e) => write!(f, "{e}"),
            Self::TooLong(len) => write!(
                f,
                "database identifier is {len} bytes; PostgreSQL allows {MAX_PG_IDENTIFIER_LEN}"
            ),
            Self::Reserved => f.write_str("database identifier names a PostgreSQL system database"),
            Self::ReservedSchema => {
                f.write_str("schema name is reserved: no pg_ prefix and not information_schema")
            }
            Self::InvalidRole => f.write_str("role name must be [A-Za-z0-9_.-]{1,63}"),
        }
    }
}

impl std::error::Error for PgIdentifierError {}

/// Checks `name` against the crate allow-list, PostgreSQL's 63-byte limit and
/// [`PG_RESERVED_DATABASES`], and returns it unchanged.
///
/// # Errors
///
/// [`PgIdentifierError`] naming the first rule the input breaks.
pub fn validate_pg_identifier(name: &str) -> Result<&str, PgIdentifierError> {
    validate_identifier(name).map_err(PgIdentifierError::Invalid)?;
    if name.len() > MAX_PG_IDENTIFIER_LEN {
        return Err(PgIdentifierError::TooLong(name.len()));
    }
    if PG_RESERVED_DATABASES
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
    {
        return Err(PgIdentifierError::Reserved);
    }
    Ok(name)
}

/// Checks a schema name: [`validate_pg_identifier`] plus a refusal of `information_schema` and any
/// name starting with `pg_` (PostgreSQL reserves that prefix), in any letter case.
///
/// # Errors
///
/// [`PgIdentifierError::ReservedSchema`], or the errors of [`validate_pg_identifier`].
pub fn validate_pg_schema(name: &str) -> Result<&str, PgIdentifierError> {
    validate_pg_identifier(name)?;
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("pg_") || lower == "information_schema" {
        return Err(PgIdentifierError::ReservedSchema);
    }
    Ok(name)
}

/// Validates `name` and wraps it in double quotes for splicing into PostgreSQL DDL. A validated
/// name cannot hold a quote, so the quoting cannot be escaped; it keeps the letter case exact.
///
/// # Errors
///
/// [`PgIdentifierError`] from [`validate_pg_identifier`].
pub fn quoted_pg_identifier(name: &str) -> Result<String, PgIdentifierError> {
    validate_pg_identifier(name).map(|name| format!("\"{name}\""))
}

/// Checks a role name before it reaches SQL as a literal: `[A-Za-z0-9_.-]{1,63}`. The `.` allows
/// pooler logins such as Supavisor's `postgres.<project>`. Quotes, `$` (dollar quoting),
/// backslashes, whitespace and control characters are refused, never escaped.
///
/// # Errors
///
/// [`PgIdentifierError::InvalidRole`].
pub fn validate_pg_role(role: &str) -> Result<&str, PgIdentifierError> {
    let valid = !role.is_empty()
        && role.len() <= MAX_PG_IDENTIFIER_LEN
        && role
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    if valid {
        Ok(role)
    } else {
        Err(PgIdentifierError::InvalidRole)
    }
}
