//! The database server registry (PARITY-SERVERS-001): the servers an operator added, which of
//! them are trusted, and the rules for using one.
//!
//! - Only an operator command adds a server. A request path reads it only to learn which tenant
//!   connections must verify the server's certificate; it uses no admin login.
//! - A password is never stored: the record names the environment variable that holds it.
//! - Every record is sealed with a keyed hash whose key is not in the database. The seal is checked
//!   before any connection to the server is opened.
//! - A server is used only while the identity seen now equals the one that was trusted. What an
//!   identity is belongs to the [`ServerProbe`]; the MySQL one is described in `mysql/servers.rs`.
//! - A tenant connection to a registered server verifies the certificate against that server's CA
//!   file only, and is refused once the server is not trusted any more, also when its pool is open
//!   already (`pins.rs`).
//! - A server that still holds tenants cannot be removed ([`ServerStore::remove`]).
//!
//! The central table is `database_servers`. The `mysql` feature has the production store and probe.

mod error;
pub(crate) mod pins;
mod record;
mod registry;

pub use error::ServerError;
pub(crate) use pins::Pin;
pub use record::{PASSWORD_ENV_PREFIX, ServerEngine, ServerRecord};
pub use registry::{ServerProbe, ServerRegistry, ServerStore, Trusted};

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;
