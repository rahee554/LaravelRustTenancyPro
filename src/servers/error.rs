//! [`ServerError`].

use std::fmt;

use crate::tenant::TenantId;

/// Why a server cannot be added, used or removed. No variant carries a password, a user name or
/// driver text.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ServerError {
    /// A field was refused; the text says which.
    Invalid(&'static str),
    /// The engine cannot be registered.
    Engine(&'static str),
    /// No server has this name.
    Unknown(String),
    /// The name or the address is registered already.
    Exists,
    /// The server was never trusted.
    Untrusted(String),
    /// The identity seen now is not the trusted one.
    Changed {
        /// The server.
        name: String,
        /// The trusted fingerprint.
        trusted: String,
        /// The fingerprint seen now.
        seen: String,
    },
    /// The password variable is unset.
    NoPassword(String),
    /// The CA file cannot be read.
    CaFile(String),
    /// The server did not answer over verified TLS, or refused the login.
    Unreachable(String),
    /// The server is not of the registered engine.
    WrongEngine(String),
    /// The server still holds these tenants.
    HasTenants(String, Vec<TenantId>),
    /// The central database failed.
    Store,
    /// The key that seals the records is unset or too short.
    NoKey,
    /// A record was not written by this application with its key.
    Tampered(String),
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(what) => write!(f, "refused: {what}"),
            Self::Engine(engine) => write!(
                f,
                "a database server can be registered for `mysql` or `mariadb` only; the engine \
                 `{engine}` is refused"
            ),
            Self::Unknown(name) => write!(f, "no registered server `{name}`"),
            Self::Exists => f.write_str("that server name or address is registered already"),
            Self::Untrusted(name) => write!(
                f,
                "server `{name}` is not trusted; run `tenancy:server-trust {name}`"
            ),
            Self::Changed {
                name,
                trusted,
                seen,
            } => write!(
                f,
                "server `{name}` changed its identity: trusted {trusted}, seen {seen}. If you \
                 expect this, run `tenancy:server-trust {name} --confirm={name}`"
            ),
            Self::NoPassword(var) => write!(f, "the environment variable `{var}` is not set"),
            Self::CaFile(name) => write!(f, "the CA file of server `{name}` cannot be read"),
            Self::Unreachable(name) => write!(
                f,
                "server `{name}` cannot be reached over verified TLS with that login (driver text \
                 withheld): check the address, that the certificate is signed by the CA file and \
                 names the host, and the user and password"
            ),
            Self::WrongEngine(name) => {
                write!(f, "server `{name}` is not of its registered engine")
            }
            Self::HasTenants(name, tenants) => {
                let shown: Vec<&str> = tenants.iter().take(20).map(TenantId::as_str).collect();
                write!(
                    f,
                    "server `{name}` holds {} tenant(s) and cannot be removed: {}",
                    tenants.len(),
                    shown.join(", ")
                )
            }
            Self::NoKey => f.write_str(
                "set TENANCY_PRO_REGISTRY_KEY to a random value of at least 32 characters; it \
                 seals the server records",
            ),
            Self::Tampered(name) => write!(
                f,
                "server `{}` has a record that this key did not seal: it was changed in the \
                 database, or the key changed. Nothing was sent to it",
                name.escape_default()
            ),
            Self::Store => f.write_str(
                "the central database reported an error (text withheld); are the central \
                 migrations applied?",
            ),
        }
    }
}

impl std::error::Error for ServerError {}
