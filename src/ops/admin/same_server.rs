//! Whether a resumed `tenant:create` asks for the server its tenant is already on.

use crate::database::split_endpoint;

/// Whether two `host[:port]` texts name the same server as written. A text without a port means
/// the default one, on both sides.
pub(super) fn same_server(asked: &str, stored: &str) -> bool {
    let (asked, stored) = (asked.trim(), stored.trim());
    match (split_endpoint(asked), split_endpoint(stored)) {
        (Ok((host, port)), Ok((stored, stored_port))) => {
            port == stored_port && host.eq_ignore_ascii_case(stored)
        }
        _ => asked.eq_ignore_ascii_case(stored),
    }
}

#[cfg(test)]
mod tests {
    use super::same_server;

    #[test]
    fn a_server_is_the_same_with_and_without_the_default_port() {
        assert!(same_server("DB.internal", "db.internal:3306"));
        assert!(same_server("[::1]:3306", "::1"));
        for (asked, stored) in [
            ("db.internal:3307", "db.internal"),
            ("db-b", "db-a"),
            ("127.0.0.1", "localhost"),
            ("", "db"),
        ] {
            assert!(!same_server(asked, stored), "{asked} {stored}");
        }
    }
}
