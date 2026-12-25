//! Host and port of a tenant database server.
//!
//! [`TenantDatabase::host`](crate::TenantDatabase) holds `host`, `host:port`, `[v6]` or
//! `[v6]:port`. Tools such as `mysqldump` need the two parts apart (`--host` and `--port`), so this
//! module splits the text once, with one rule, and applies the MySQL default port 3306 when none is
//! given. A port is never guessed: anything that is not `1..=65535` in digits is refused.

use std::fmt;
use std::net::Ipv6Addr;

/// The MySQL default port, used when a host carries none.
pub const DEFAULT_PORT: u16 = 3306;

/// The PostgreSQL default port, used when the host of a PostgreSQL tenant carries none.
pub(crate) const POSTGRES_PORT: u16 = 5432;

/// The host text is not a usable `host[:port]`. The message never repeats the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointError;

impl fmt::Display for EndpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("database host is not a valid host or host:port")
    }
}

impl std::error::Error for EndpointError {}

/// Splits `raw` into the bare host (no brackets) and the port, which is [`DEFAULT_PORT`] when the
/// text has none.
///
/// Accepted: `host`, `host:port`, `[v6]`, `[v6]:port`, and a bare IPv6 literal (several colons, no
/// port). Refused: an empty host, whitespace or control characters, a leading `-` (it would read as
/// an option to a command line tool), a malformed IPv6 literal, text after `]` other than
/// `:port`, and a port that is not digits in `1..=65535`.
///
/// # Errors
///
/// [`EndpointError`] for any refused input.
pub fn split_endpoint(raw: &str) -> Result<(&str, u16), EndpointError> {
    split_endpoint_or(raw, DEFAULT_PORT)
}

/// [`split_endpoint`] for an engine whose default port is `default`: only a text without a port
/// gets it.
pub(crate) fn split_endpoint_or(raw: &str, default: u16) -> Result<(&str, u16), EndpointError> {
    let (host, port) = if let Some(rest) = raw.strip_prefix('[') {
        let (host, tail) = rest.split_once(']').ok_or(EndpointError)?;
        ipv6(host)?;
        match tail {
            "" => (host, None),
            _ => (host, Some(tail.strip_prefix(':').ok_or(EndpointError)?)),
        }
    } else {
        match raw.split_once(':') {
            Some((host, port)) if !port.contains(':') => (host, Some(port)),
            Some(_) => {
                ipv6(raw)?;
                (raw, None)
            }
            None => (raw, None),
        }
    };
    if host.is_empty()
        || host.starts_with('-')
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(EndpointError);
    }
    let port = match port {
        Some(text) => parse_port(text)?,
        None => default,
    };
    Ok((host, port))
}

/// The inverse of [`split_endpoint`]: `host`, or `host:port` when `port` is not the default. An
/// IPv6 literal is bracketed whenever a port is written.
///
/// # Errors
///
/// [`EndpointError`] when `host` is not a valid bare host.
pub fn join_host_port(host: &str, port: u16) -> Result<String, EndpointError> {
    if port != DEFAULT_PORT {
        return host_with_port(host, port);
    }
    let v6 = bare(host)?;
    Ok(if v6 {
        format!("[{host}]")
    } else {
        host.to_owned()
    })
}

/// `host:port`, with the port written whatever it is. For an engine whose default port is not
/// [`DEFAULT_PORT`], where leaving 3306 out would mean another port.
pub(crate) fn host_with_port(host: &str, port: u16) -> Result<String, EndpointError> {
    Ok(if bare(host)? {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    })
}

/// Refuses a `host` that is not a valid bare host; tells whether it is an IPv6 literal.
fn bare(host: &str) -> Result<bool, EndpointError> {
    // Port 0 is never written, so it can only be the default given here.
    if split_endpoint_or(host, 0)? != (host, 0) {
        return Err(EndpointError);
    }
    Ok(host.contains(':'))
}

fn ipv6(text: &str) -> Result<(), EndpointError> {
    text.parse::<Ipv6Addr>()
        .map(|_| ())
        .map_err(|_| EndpointError)
}

fn parse_port(text: &str) -> Result<u16, EndpointError> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EndpointError);
    }
    match text.parse::<u16>() {
        Ok(port) if port != 0 => Ok(port),
        _ => Err(EndpointError),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_every_accepted_shape() {
        assert_eq!(split_endpoint("db.local"), Ok(("db.local", 3306)));
        assert_eq!(split_endpoint("db.local:3307"), Ok(("db.local", 3307)));
        assert_eq!(split_endpoint("127.0.0.1:1"), Ok(("127.0.0.1", 1)));
        assert_eq!(split_endpoint("[::1]"), Ok(("::1", 3306)));
        assert_eq!(split_endpoint("[::1]:3310"), Ok(("::1", 3310)));
        assert_eq!(split_endpoint("::1"), Ok(("::1", 3306)));
        assert_eq!(split_endpoint("db:65535"), Ok(("db", 65535)));
    }

    #[test]
    fn refuses_everything_else() {
        for bad in [
            "",
            ":3306",
            "db:",
            "db:0",
            "db:65536",
            "db:+1",
            "db:1x",
            "db: 1",
            "-h",
            "-h:3306",
            "d b",
            "db\n",
            "db\u{0}",
            "[::1",
            "[::1]x",
            "[::1]:",
            "[nope]",
            "a:b:c",
            "[db]:3306",
        ] {
            assert_eq!(split_endpoint(bad), Err(EndpointError), "input {bad:?}");
        }
    }

    #[test]
    fn join_round_trips_and_omits_the_default_port() {
        assert_eq!(join_host_port("db", 3306).unwrap(), "db");
        assert_eq!(join_host_port("db", 3307).unwrap(), "db:3307");
        assert_eq!(join_host_port("::1", 3306).unwrap(), "[::1]");
        assert_eq!(join_host_port("::1", 3307).unwrap(), "[::1]:3307");
        for (host, port) in [("db", 3306), ("db", 9), ("::1", 3306), ("::1", 9)] {
            let joined = join_host_port(host, port).unwrap();
            assert_eq!(split_endpoint(&joined), Ok((host, port)));
        }
    }

    #[test]
    fn join_refuses_a_host_that_already_has_a_port() {
        assert_eq!(join_host_port("db:3307", 3308), Err(EndpointError));
        assert_eq!(join_host_port("", 3306), Err(EndpointError));
        assert_eq!(join_host_port("-h", 3306), Err(EndpointError));
    }

    /// Every port with every default: a written port is kept, and only a text without one gets the
    /// default.
    #[test]
    fn the_default_port_is_used_only_when_none_is_written() {
        for default in [3306, 5432] {
            for (raw, host) in [("db", "db"), ("[::1]", "::1"), ("::1", "::1")] {
                assert_eq!(split_endpoint_or(raw, default), Ok((host, default)));
                for port in 1..=u16::MAX {
                    let written = host_with_port(host, port).unwrap();
                    assert_eq!(split_endpoint_or(&written, default), Ok((host, port)));
                }
            }
        }
        for bad in ["", "db:1", "[::1]", "-h", "[::1]:1"] {
            assert_eq!(host_with_port(bad, 3306), Err(EndpointError), "{bad:?}");
        }
    }

    #[test]
    fn error_text_does_not_echo_the_input() {
        assert!(!EndpointError.to_string().contains("secret"));
    }
}
