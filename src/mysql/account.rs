//! MySQL account names for per-tenant database users (ISO-DBUSER-001, ADR-0005).
//!
//! `CREATE USER`, `GRANT` and `DROP USER` cannot take a bound parameter for an account name, so the
//! name is spliced into the statement. Both parts are therefore built by allow-list constructors
//! and carry no quote, backslash, whitespace or control character: a value of these types is safe
//! to put between single quotes.

use std::fmt;

use crate::tenant::DatabaseName;

/// MySQL 8 limits a user name to 32 characters.
pub const MAX_USER_LEN: usize = 32;

/// The account name or host is not allowed. The message never repeats the rejected text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AccountError {
    /// A user must be `[A-Za-z0-9_]{1,32}`.
    InvalidUser,
    /// A host must be `[A-Za-z0-9._:%-]{1,255}`: a name, an IP address, or a `%` pattern.
    InvalidHost,
}

impl fmt::Display for AccountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidUser => "database user name must be [A-Za-z0-9_]{1,32}",
            Self::InvalidHost => "database user host must be [A-Za-z0-9._:%-]{1,255}",
        })
    }
}

impl std::error::Error for AccountError {}

/// A validated MySQL user name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbUser(String);

impl DbUser {
    /// Validates `[A-Za-z0-9_]{1,32}`.
    pub fn new(name: impl Into<String>) -> Result<Self, AccountError> {
        let name = name.into();
        let ok = !name.is_empty()
            && name.len() <= MAX_USER_LEN
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if ok {
            Ok(Self(name))
        } else {
            Err(AccountError::InvalidUser)
        }
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A validated host part of a MySQL account (`'user'@'host'`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbHost(String);

impl DbHost {
    /// Validates `[A-Za-z0-9._:%-]{1,255}`.
    pub fn new(host: impl Into<String>) -> Result<Self, AccountError> {
        let host = host.into();
        let ok = !host.is_empty()
            && host.len() <= 255
            && host.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'%' | b'-')
            });
        if ok {
            Ok(Self(host))
        } else {
            Err(AccountError::InvalidHost)
        }
    }

    /// The host as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for DbHost {
    /// `localhost` (owner decision, ADR-0005): the account can log in only from the database
    /// server's own host. An application on another host, or reaching a container through a
    /// published port, must configure its host or pattern explicitly (`10.0.%`); `%` (any host)
    /// is used only when configured.
    fn default() -> Self {
        Self("localhost".to_owned())
    }
}

/// The deterministic user name for a tenant database: `u_<database>` when that fits in 32
/// characters, otherwise `u_<first 13 characters>_<16 hex digits of an FNV-1a hash of the full
/// name>`. The same database always maps to the same user, so a drop can recognise the account it
/// created, and two databases that share a long prefix still get different users.
pub fn tenant_user_name(database: &DatabaseName) -> DbUser {
    let db = database.as_str();
    let name = if 2 + db.len() <= MAX_USER_LEN {
        format!("u_{db}")
    } else {
        format!("u_{}_{:016x}", &db[..13], fnv1a(db.as_bytes()))
    };
    DbUser(name)
}

/// The second account name of a tenant database, used by rotation (`tenant:db-users`): the name of
/// [`tenant_user_name`] with `v_` instead of `u_`, so it is never another database's first name.
pub fn tenant_user_twin(database: &DatabaseName) -> DbUser {
    DbUser(format!("v{}", &tenant_user_name(database).as_str()[1..]))
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, b| {
        (hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_and_hosts_use_an_allow_list() {
        assert!(DbUser::new("u_tenant_1").is_ok());
        assert!(DbUser::new("a".repeat(32)).is_ok());
        for bad in [
            "",
            "a'b",
            "a b",
            "a;b",
            "a`b",
            "a\\b",
            "a-b",
            "\u{e4}",
            &"a".repeat(33),
        ] {
            assert_eq!(DbUser::new(bad), Err(AccountError::InvalidUser), "{bad:?}");
        }
        for ok in ["%", "localhost", "10.0.%", "db-1.example.com", "::1"] {
            assert!(DbHost::new(ok).is_ok(), "{ok}");
        }
        for bad in ["", "a'b", "a b", "a@b", "a\\b", "a;b", "a\n", "a`b", "a\"b"] {
            assert_eq!(DbHost::new(bad), Err(AccountError::InvalidHost), "{bad:?}");
        }
        assert_eq!(
            DbHost::default().as_str(),
            "localhost",
            "never % by default"
        );
    }

    #[test]
    fn short_database_names_map_to_a_readable_user() {
        let db = DatabaseName::new("tenant_acme").unwrap();
        assert_eq!(tenant_user_name(&db).as_str(), "u_tenant_acme");
        let edge = DatabaseName::new("a".repeat(30)).unwrap();
        assert_eq!(tenant_user_name(&edge).as_str().len(), 32);
    }

    #[test]
    fn the_twin_differs_only_in_its_prefix() {
        for name in ["acme".to_owned(), "a".repeat(30), "a".repeat(60)] {
            let db = DatabaseName::new(name).unwrap();
            let (first, twin) = (tenant_user_name(&db), tenant_user_twin(&db));
            assert_eq!(first.as_str()[1..], twin.as_str()[1..]);
            assert!(twin.as_str().starts_with("v_"));
            assert!(DbUser::new(twin.as_str()).is_ok());
        }
    }

    #[test]
    fn long_database_names_are_shortened_with_a_hash_and_stay_distinct() {
        let a = DatabaseName::new(format!("tenant_shared_prefix_{}", "a".repeat(30))).unwrap();
        let b = DatabaseName::new(format!("tenant_shared_prefix_{}", "b".repeat(30))).unwrap();
        let (ua, ub) = (tenant_user_name(&a), tenant_user_name(&b));
        assert_eq!(ua.as_str().len(), 32);
        assert_ne!(ua, ub);
        assert_eq!(ua, tenant_user_name(&a), "deterministic");
        assert!(DbUser::new(ua.as_str()).is_ok());
    }
}
