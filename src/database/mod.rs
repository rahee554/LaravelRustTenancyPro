//! Database location helpers that do not need the framework, and (feature `laravel`) the
//! fail-closed default connection.
//!
//! The package's own central migrations live in `database/migrations` and are compiled in by
//! `src/migrations.rs`.

pub mod endpoint;
#[cfg(feature = "laravel")]
pub mod fail_closed;

pub use endpoint::{DEFAULT_PORT, EndpointError, join_host_port, split_endpoint};
#[cfg(feature = "laravel")]
pub use fail_closed::{NO_TENANT_CONNECTION, fails_closed, scoped_connection};
