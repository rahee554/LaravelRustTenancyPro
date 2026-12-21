//! Host and port of a PostgreSQL tenant server.
//!
//! The text is parsed by the crate's one endpoint parser
//! ([`crate::database::endpoint::split_endpoint`]), so PostgreSQL and MySQL agree on what a host
//! means and refuse the same malformed input. Only the default differs: a host without a port is
//! PostgreSQL's 5432, not MySQL's 3306. A port written explicitly is kept, whatever its value.

use crate::database::endpoint::{EndpointError, split_endpoint};

/// The PostgreSQL default port, used when a host carries none.
pub const DEFAULT_PORT: u16 = 5432;

/// Splits `host`, `host:port`, `[v6]`, `[v6]:port` or a bare IPv6 literal into the bare host and
/// the port, which is [`DEFAULT_PORT`] when the text has none.
///
/// # Errors
///
/// [`EndpointError`] for anything [`split_endpoint`] refuses. The error never repeats the text.
pub fn split_pg_endpoint(raw: &str) -> Result<(&str, u16), EndpointError> {
    let (host, port) = split_endpoint(raw)?;
    Ok((host, if has_port(raw) { port } else { DEFAULT_PORT }))
}

/// Whether `raw` (already accepted by [`split_endpoint`]) writes a port: `[v6]:port`, or exactly
/// one colon outside brackets. A bare IPv6 literal has several colons and no port.
fn has_port(raw: &str) -> bool {
    match raw.strip_prefix('[') {
        Some(rest) => rest.contains("]:"),
        None => raw.matches(':').count() == 1,
    }
}
