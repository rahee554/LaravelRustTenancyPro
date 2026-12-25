//! Per-tenant PostgreSQL login roles (PG-ROLE-001, ADR-0010): the role name, its settings and
//! what a create returns.
//!
//! `CREATE ROLE`, `GRANT` and `DROP ROLE` cannot take a bound parameter for a role name, so the
//! name is spliced into the statement between double quotes. A [`PgRole`] is therefore built only
//! by an allow-list constructor (`[A-Za-z0-9_]{1,63}`): it cannot hold a quote, so it cannot end
//! the quoted identifier.

use std::fmt;
use std::num::NonZeroU32;

use super::identifier::{
    MAX_PG_IDENTIFIER_LEN, PgIdentifierError, validate_pg_identifier, validate_pg_schema,
};
use crate::secret::Secret;

/// The prefix of every generated tenant role. It keeps generated roles apart from the `pg_`
/// names PostgreSQL reserves.
pub const ROLE_PREFIX: &str = "tr_";

/// Characters of the database name kept when the full name does not fit: 3 (`tr_`) + 43 + 1 (`_`)
/// + 16 hex digits = 63 bytes.
const KEPT: usize = MAX_PG_IDENTIFIER_LEN - ROLE_PREFIX.len() - 1 - 16;

/// A validated PostgreSQL role name: `[A-Za-z0-9_]{1,63}`, never starting with `pg_` (reserved
/// by PostgreSQL) in any letter case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgRole(String);

impl PgRole {
    /// Validates `name`.
    ///
    /// # Errors
    ///
    /// [`PgIdentifierError::InvalidRole`] for any other name. The error never repeats it.
    pub fn new(name: impl Into<String>) -> Result<Self, PgIdentifierError> {
        let name = name.into();
        let valid = !name.is_empty()
            && name.len() <= MAX_PG_IDENTIFIER_LEN
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !name
                .get(..3)
                .is_some_and(|start| start.eq_ignore_ascii_case("pg_"));
        if valid {
            Ok(Self(name))
        } else {
            Err(PgIdentifierError::InvalidRole)
        }
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The name between double quotes, for DDL. It keeps the letter case exact.
    pub(super) fn quoted(&self) -> String {
        format!("\"{}\"", self.0)
    }
}

impl fmt::Display for PgRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The deterministic role for a tenant database: `tr_<database>` when that fits in PostgreSQL's 63
/// bytes, otherwise `tr_<first 43 characters>_<16 hex digits of an FNV-1a hash of the full name>`.
/// The same database always maps to the same role, so a drop can recognise the role it created,
/// and two databases that share a long prefix still get different roles.
///
/// # Errors
///
/// [`PgIdentifierError`] when `database` breaks PostgreSQL's identifier rules.
pub fn tenant_role_name(database: &str) -> Result<PgRole, PgIdentifierError> {
    let database = validate_pg_identifier(database)?;
    let name = if ROLE_PREFIX.len() + database.len() <= MAX_PG_IDENTIFIER_LEN {
        format!("{ROLE_PREFIX}{database}")
    } else {
        // A validated name is ASCII, so any byte index is a character boundary.
        format!(
            "{ROLE_PREFIX}{}_{:016x}",
            &database[..KEPT],
            fnv1a(database.as_bytes())
        )
    };
    PgRole::new(name)
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, b| {
        (hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The second role name of `database`, used by rotation (`tenant:db-users`): the name of
/// [`tenant_role_name`] with `tq_` instead of `tr_`, so it is never another database's first name.
///
/// # Errors
///
/// As [`tenant_role_name`].
pub fn tenant_role_twin(database: &str) -> Result<PgRole, PgIdentifierError> {
    let first = tenant_role_name(database)?;
    PgRole::new(format!("tq_{}", &first.as_str()[ROLE_PREFIX.len()..]))
}

/// A role created for one tenant database. The password is a [`Secret`], redacted in `Debug`.
#[derive(Debug, Clone)]
pub struct ProvisionedRole {
    /// The login role. Store it as the tenant's database user (`tenants.db_username`).
    pub role: PgRole,
    /// The generated password. Store it with the tenant record (`tenants.db_password`); never log
    /// it.
    pub password: Secret,
}

/// Settings for per-tenant roles. Off unless the application calls
/// [`PostgresDatabaseManager::create_tenant_role`](super::PostgresDatabaseManager::create_tenant_role).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgRoleSettings {
    schema: String,
    connection_limit: Option<NonZeroU32>,
}

impl Default for PgRoleSettings {
    /// Schema `public`, no connection limit.
    fn default() -> Self {
        Self {
            schema: "public".to_owned(),
            connection_limit: None,
        }
    }
}

impl PgRoleSettings {
    /// Grants the role its table privileges in `schema` instead of `public`.
    ///
    /// # Errors
    ///
    /// [`PgIdentifierError`] when `schema` breaks PostgreSQL's identifier rules.
    pub fn with_schema(mut self, schema: impl Into<String>) -> Result<Self, PgIdentifierError> {
        let schema = schema.into();
        validate_pg_schema(&schema)?;
        self.schema = schema;
        Ok(self)
    }

    /// Caps the role's simultaneous connections (`CONNECTION LIMIT`). Non-zero, because
    /// PostgreSQL reads `0` as "no connection allowed".
    #[must_use]
    pub fn with_connection_limit(mut self, limit: NonZeroU32) -> Self {
        self.connection_limit = Some(limit);
        self
    }

    /// The schema the role gets its privileges in.
    pub fn schema(&self) -> &str {
        &self.schema
    }

    /// The connection cap, if any.
    pub fn connection_limit(&self) -> Option<NonZeroU32> {
        self.connection_limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_use_an_allow_list_and_refuse_the_pg_prefix() {
        assert!(PgRole::new("tr_tenant_1").is_ok());
        assert!(PgRole::new("a".repeat(63)).is_ok());
        for bad in [
            "",
            "a\"b",
            "a'b",
            "a b",
            "a;b",
            "a$b",
            "a-b",
            "a.b",
            "a\\b",
            "\u{e4}",
            "pg_x",
            "PG_x",
            "Pg_signal",
        ] {
            assert_eq!(
                PgRole::new(bad),
                Err(PgIdentifierError::InvalidRole),
                "{bad:?}"
            );
        }
        assert_eq!(
            PgRole::new("a".repeat(64)),
            Err(PgIdentifierError::InvalidRole)
        );
        assert_eq!(PgRole::new("tr_x").unwrap().quoted(), "\"tr_x\"");
    }

    #[test]
    fn short_database_names_map_to_a_readable_role() {
        assert_eq!(
            tenant_role_name("tenant_acme").unwrap().as_str(),
            "tr_tenant_acme"
        );
        let edge = "a".repeat(60);
        assert_eq!(tenant_role_name(&edge).unwrap().as_str().len(), 63);
    }

    #[test]
    fn long_database_names_are_hashed_within_63_bytes_and_stay_distinct() {
        let a = format!("tenant_shared_prefix_{}", "a".repeat(42));
        let b = format!("tenant_shared_prefix_{}", "b".repeat(42));
        assert_eq!(a.len(), 63);
        let (ra, rb) = (tenant_role_name(&a).unwrap(), tenant_role_name(&b).unwrap());
        assert_eq!(ra.as_str().len(), 63);
        assert_eq!(rb.as_str().len(), 63);
        assert_ne!(ra, rb);
        assert_eq!(ra, tenant_role_name(&a).unwrap(), "deterministic");
        assert!(ra.as_str().starts_with(ROLE_PREFIX));
        let near = "a".repeat(61);
        assert_eq!(tenant_role_name(&near).unwrap().as_str().len(), 63);
    }

    #[test]
    fn the_twin_differs_only_in_its_prefix() {
        for database in ["acme".to_owned(), "a".repeat(63)] {
            let first = tenant_role_name(&database).unwrap();
            let twin = tenant_role_twin(&database).unwrap();
            assert_eq!(first.as_str()[3..], twin.as_str()[3..]);
            assert!(twin.as_str().starts_with("tq_"));
        }
    }

    #[test]
    fn invalid_database_names_make_no_role() {
        for bad in ["", "a\"b", "postgres", "Template1", &"a".repeat(64)] {
            assert!(tenant_role_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn settings_validate_the_schema_and_never_allow_a_zero_limit() {
        let settings = PgRoleSettings::default();
        assert_eq!(settings.schema(), "public");
        assert_eq!(settings.connection_limit(), None);
        assert!(PgRoleSettings::default().with_schema("app").is_ok());
        for bad in [
            "",
            "a\"b",
            "a b",
            "a;b",
            "pg_catalog",
            "PG_Temp",
            "pg_toast",
            "information_schema",
            "Information_Schema",
        ] {
            assert!(
                PgRoleSettings::default().with_schema(bad).is_err(),
                "{bad:?}"
            );
        }
        let capped = PgRoleSettings::default().with_connection_limit(NonZeroU32::new(5).unwrap());
        assert_eq!(capped.connection_limit().map(NonZeroU32::get), Some(5));
    }

    #[test]
    fn a_provisioned_role_never_prints_its_password() {
        let made = ProvisionedRole {
            role: PgRole::new("tr_a").unwrap(),
            password: Secret::new("Zq8k9LwvP9mN4rTqwe12"),
        };
        let shown = format!("{made:?}");
        assert!(!shown.contains("Zq8k9LwvP9mN4rTqwe12"));
        assert!(shown.contains("tr_a"));
    }
}
