//! One registered server, and the rules its fields must pass. The same rules run when an operator
//! adds it and when it is read back, so an edited row cannot widen them.

use std::fmt;

use crate::database::endpoint::{join_host_port, split_endpoint};
use crate::pool::ConnectionEngine;
use crate::secret::Secret;

use super::ServerError;

/// The variable a server's password is read from must start with this. It keeps an edited row from
/// sending another secret of the application (such as `APP_KEY`) to a server as a password.
pub const PASSWORD_ENV_PREFIX: &str = "TENANCY_PRO_SERVER_";

/// The engines a server can be registered for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ServerEngine {
    /// MySQL.
    MySql,
    /// MariaDB.
    MariaDb,
}

impl ServerEngine {
    /// The stored and printed name, as `tenants.db_engine` spells it.
    pub fn name(self) -> &'static str {
        match self {
            Self::MySql => "mysql",
            Self::MariaDb => "mariadb",
        }
    }

    /// The engine a tenant on such a server is stored with (`tenants.db_engine`).
    pub fn engine(self) -> ConnectionEngine {
        match self {
            Self::MySql => ConnectionEngine::MySql,
            Self::MariaDb => ConnectionEngine::MariaDb,
        }
    }

    /// `mysql` or `mariadb`. `pgsql` and `sqlite` are refused by name: nothing in this crate
    /// creates tenants on them through a server, so nothing could be placed there.
    ///
    /// # Errors
    ///
    /// [`ServerError::Engine`] for every other text.
    pub fn parse(raw: &str) -> Result<Self, ServerError> {
        match raw {
            "mysql" => Ok(Self::MySql),
            "mariadb" => Ok(Self::MariaDb),
            "pgsql" | "postgres" | "postgresql" => Err(ServerError::Engine("pgsql")),
            "sqlite" => Err(ServerError::Engine("sqlite")),
            _ => Err(ServerError::Engine("unknown")),
        }
    }
}

/// A registered server. It holds no password. `Debug` leaves out the admin user.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerRecord {
    /// The operator's name for it.
    pub name: String,
    /// Its engine.
    pub engine: ServerEngine,
    /// `host[:port]`, host lower-cased, the default port 3306 left out.
    pub address: String,
    /// The admin login.
    pub username: String,
    /// The environment variable that holds the admin password.
    pub password_env: String,
    /// The certificate authority file the server's certificate must be signed by.
    pub ca_file: String,
    /// The trusted identity, or `None` while the server is not trusted.
    pub fingerprint: Option<String>,
    /// The keyed hash of the other fields ([`ServerProbe::seal`](super::ServerProbe::seal)).
    pub seal: Option<String>,
}

impl fmt::Debug for ServerRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerRecord")
            .field("name", &self.name)
            .field("engine", &self.engine)
            .field("address", &self.address)
            .field("trusted", &self.fingerprint.is_some())
            .finish_non_exhaustive()
    }
}

fn valid_name(name: &str) -> bool {
    let word = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    name.len() <= 32
        && name.bytes().next().is_some_and(word)
        && name.bytes().all(|b| word(b) || b == b'_' || b == b'-')
}

fn valid_password_env(name: &str) -> bool {
    name.len() <= 128
        && name
            .strip_prefix(PASSWORD_ENV_PREFIX)
            .is_some_and(|rest| !rest.is_empty())
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn valid_text(text: &str, max: usize) -> bool {
    !text.is_empty() && text.len() <= max && !text.chars().any(char::is_control)
}

impl ServerRecord {
    /// A validated, untrusted record.
    ///
    /// # Errors
    ///
    /// [`ServerError`] naming the refused field, never its value.
    pub fn new(
        name: &str,
        engine: &str,
        address: &str,
        username: &str,
        password_env: &str,
        ca_file: &str,
    ) -> Result<Self, ServerError> {
        if !valid_name(name) {
            return Err(ServerError::Invalid(
                "the server name: 1 to 32 of a-z, 0-9, `_` and `-`, starting with a letter or digit",
            ));
        }
        let engine = ServerEngine::parse(engine)?;
        let address = split_endpoint(address)
            .ok()
            .and_then(|(host, port)| join_host_port(&host.to_ascii_lowercase(), port).ok())
            .ok_or(ServerError::Invalid(
                "the server address: host or host:port",
            ))?;
        if !valid_text(username, 128) {
            return Err(ServerError::Invalid("the admin user"));
        }
        if !valid_password_env(password_env) {
            return Err(ServerError::Invalid(
                "the password variable: TENANCY_PRO_SERVER_ followed by A-Z, 0-9 or `_`",
            ));
        }
        if !valid_text(ca_file, 1024) {
            return Err(ServerError::Invalid(
                "the CA file: without it the server's TLS identity cannot be verified",
            ));
        }
        Ok(Self {
            name: name.to_owned(),
            engine,
            address,
            username: username.to_owned(),
            password_env: password_env.to_owned(),
            ca_file: ca_file.to_owned(),
            fingerprint: None,
            seal: None,
        })
    }

    /// The admin password, from the process environment (`Application::run` loads `.env` into it).
    ///
    /// # Errors
    ///
    /// [`ServerError::NoPassword`] when the variable is unset or empty, or is not one this
    /// registry may read.
    pub fn password(&self) -> Result<Secret, ServerError> {
        Some(self.password_env.as_str())
            .filter(|name| valid_password_env(name))
            .and_then(|name| std::env::var(name).ok())
            .filter(|value| !value.is_empty())
            .map(Secret::new)
            .ok_or_else(|| ServerError::NoPassword(self.password_env.escape_default().to_string()))
    }
}
