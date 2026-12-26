//! The database administrator's login that an owner stores in the Admin Console: one for MySQL or
//! MariaDB and one for PostgreSQL.
//!
//! - It is kept in the central table `tenancy_root_logins`, encrypted as a whole ([`seal`]): the
//!   host, the user and the password.
//! - With an entry, every privileged statement (create and drop a tenant's database, its users,
//!   PostgreSQL tenant migrations, moves) uses it. Without one, the configured admin connection is
//!   used, as before ([`admin_connection`]).
//! - An entry that cannot be read is an error. The configured connection never takes its place.
//! - It does not touch the servers of `tenancy:server-add`, which have logins of their own.

#[cfg(feature = "admin-console")]
pub(crate) mod check;
mod connect;
pub(crate) mod seal;
pub(crate) mod store;

use std::fmt;

use laravel::config::database::SslMode;

use crate::database::endpoint::{DEFAULT_PORT, POSTGRES_PORT, host_with_port};
use crate::pool::ConnectionEngine;
use crate::secret::Secret;

#[cfg(any(feature = "mysql", feature = "postgres"))]
pub(crate) use connect::admin_connection;

/// Which servers a login is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Family {
    /// MySQL and MariaDB.
    MySql,
    Postgres,
}

impl Family {
    pub(crate) const ALL: [Self; 2] = [Self::MySql, Self::Postgres];

    /// The stored key, and the word in the console's addresses.
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::MySql => "mysql",
            Self::Postgres => "pgsql",
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::MySql => "MySQL or MariaDB",
            Self::Postgres => "PostgreSQL",
        }
    }

    pub(crate) const fn port(self) -> u16 {
        match self {
            Self::MySql => DEFAULT_PORT,
            Self::Postgres => POSTGRES_PORT,
        }
    }

    fn holds(self, engine: ConnectionEngine) -> bool {
        match self {
            Self::MySql => engine.is_mysql_family(),
            Self::Postgres => engine == ConnectionEngine::Postgres,
        }
    }
}

/// How the connection is protected, weakest last.
pub(crate) const TLS_MODES: [SslMode; 5] = [
    SslMode::VerifyFull,
    SslMode::VerifyCa,
    SslMode::Require,
    SslMode::Prefer,
    SslMode::Disable,
];

/// The mode with exactly this name.
pub(crate) fn tls_mode(name: &str) -> Option<SslMode> {
    TLS_MODES.into_iter().find(|mode| mode.as_str() == name)
}

/// The fields as they were typed or read back.
pub(crate) struct Fields<'a> {
    pub(crate) host: &'a str,
    pub(crate) port: u16,
    pub(crate) username: &'a str,
    pub(crate) password: Secret,
    pub(crate) tls: &'a str,
    pub(crate) ca_file: &'a str,
}

/// A checked login. `Debug` leaves out the user and the password.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct RootLogin {
    pub(crate) family: Family,
    /// MySQL and MariaDB differ in places, so the server's own answer is kept.
    pub(crate) engine: ConnectionEngine,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) username: String,
    pub(crate) password: Secret,
    pub(crate) tls: SslMode,
    /// Empty: none.
    pub(crate) ca_file: String,
}

impl fmt::Debug for RootLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RootLogin")
            .field("engine", &self.engine)
            .field("server", &self.server())
            .field("tls", &self.tls)
            .finish_non_exhaustive()
    }
}

/// One line of text without control characters.
fn plain(text: &str, most: usize) -> bool {
    text.chars().count() <= most && !text.chars().any(char::is_control)
}

/// A name or an address: no socket path, no list of hosts, no user or port in it.
fn is_host(host: &str) -> bool {
    host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':'))
        && host_with_port(host, 1).is_ok()
}

impl RootLogin {
    /// Checks the fields. `Err` is a sentence for the owner that repeats no value.
    ///
    /// The same rules run on what is read back.
    pub(crate) fn new(
        family: Family,
        engine: ConnectionEngine,
        fields: Fields<'_>,
    ) -> Result<Self, &'static str> {
        if !family.holds(engine) {
            return Err("The engine does not fit.");
        }
        let host = fields.host.to_ascii_lowercase();
        if !is_host(&host) {
            return Err("Enter one host name or address, without a port.");
        }
        if fields.port == 0 {
            return Err("Enter a port from 1 to 65535.");
        }
        if fields.username.is_empty() || !plain(fields.username, 128) {
            return Err("Enter the user: at most 128 characters.");
        }
        if fields.password.expose().is_empty() || !plain(fields.password.expose(), 512) {
            return Err("Enter the password: at most 512 characters.");
        }
        let tls = tls_mode(fields.tls).ok_or("Choose how the connection is protected.")?;
        if !plain(fields.ca_file, 1024) {
            return Err("The certificate file's path is not valid.");
        }
        if !fields.ca_file.is_empty() && !matches!(tls, SslMode::VerifyCa | SslMode::VerifyFull) {
            return Err("A certificate file is only used when the certificate is checked.");
        }
        Ok(Self {
            family,
            engine,
            host,
            port: fields.port,
            username: fields.username.to_owned(),
            password: fields.password,
            tls,
            ca_file: fields.ca_file.to_owned(),
        })
    }

    /// `host:port`.
    pub(crate) fn server(&self) -> String {
        host_with_port(&self.host, self.port).unwrap_or_else(|_| "invalid".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields<'a>(host: &'a str, tls: &'a str, ca_file: &'a str) -> Fields<'a> {
        Fields {
            host,
            port: 3307,
            username: "root-user-x",
            password: Secret::new(" hunter2-root "),
            tls,
            ca_file,
        }
    }

    fn login(fields: Fields<'_>) -> Result<RootLogin, &'static str> {
        RootLogin::new(Family::MySql, ConnectionEngine::MySql, fields)
    }

    #[test]
    fn a_login_keeps_the_password_as_typed_and_never_shows_it() {
        let made = login(fields("DB.Internal", "require", "")).unwrap();
        assert_eq!(made.password.expose(), " hunter2-root ");
        assert_eq!(made.server(), "db.internal:3307");
        let shown = format!("{made:?}");
        assert!(!shown.contains("hunter2") && !shown.contains("root-user-x"));
    }

    #[test]
    fn unusable_fields_are_refused_without_their_values() {
        for host in [
            "",
            "db:3306",
            "/var/run/mysqld.sock",
            "a,b",
            "user@db",
            "-x",
            "[::1]",
        ] {
            assert!(login(fields(host, "require", "")).is_err(), "{host}");
        }
        assert!(login(fields("::1", "require", "")).is_ok());
        assert!(login(fields("db", "off", "")).is_err());
        assert!(login(fields("db", "require", "/ca.pem")).is_err());
        assert!(login(fields("db", "verify-full", "/ca.pem")).is_ok());
        let mut none = fields("db", "require", "");
        none.password = Secret::new("");
        assert!(login(none).is_err());
        let other = RootLogin::new(
            Family::MySql,
            ConnectionEngine::Postgres,
            fields("db", "require", ""),
        );
        assert!(other.is_err());
    }
}
