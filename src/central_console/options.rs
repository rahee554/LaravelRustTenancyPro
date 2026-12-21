//! Console settings: the `TENANCY_PRO_CONSOLE*` configuration section and the code-side options.

use laravel::config::Section;

/// URL prefix of every console route. Vendor-style, so it does not clash with application routes
/// (provider routes register first, and the first registered route wins).
pub const PREFIX: &str = "/_tenancy-pro";

/// Default for `TENANCY_PRO_CONSOLE_HOST`.
pub const DEFAULT_HOST: &str = "127.0.0.1";

/// Console settings, read from the environment when the application starts.
#[derive(Clone, Debug, Section)]
pub struct ConsoleConfig {
    /// Asks for the console. The provider still refuses it outside `APP_ENV=local|testing` and in
    /// strict mode, and fails boot when it does.
    #[env("TENANCY_PRO_CONSOLE", default = false)]
    pub enabled: bool,

    /// The only host the console answers on. A request with any other `Host` gets the canonical
    /// 404, which defeats DNS rebinding (an attacker's name resolving to 127.0.0.1).
    #[env("TENANCY_PRO_CONSOLE_HOST", default = "127.0.0.1")]
    pub host: String,
}

impl ConsoleConfig {
    /// The problem with `TENANCY_PRO_CONSOLE_HOST`, if any. A host is a DNS name or IPv4 address
    /// (`[A-Za-z0-9.-]`, no leading or trailing dot) or a bracketed IPv6 literal, without a port.
    pub fn host_problem(&self) -> Option<String> {
        if is_valid_host(&self.host) {
            None
        } else {
            Some(format!(
                "TENANCY_PRO_CONSOLE_HOST must be a host name or IP address without a port, not {:?}",
                self.host
            ))
        }
    }
}

fn is_valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if let Some(inner) = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return !inner.is_empty() && inner.chars().all(|c| c.is_ascii_hexdigit() || c == ':');
    }
    !host.starts_with('.')
        && !host.ends_with('.')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// Code-side console options, passed to
/// [`TenancyConsoleProvider::new`](super::TenancyConsoleProvider::new).
///
/// Phase 1 has none; later phases add the tenant directory and fixtures here (ADR-0011
/// decision 8). Build it with [`ConsoleOptions::new`].
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct ConsoleOptions {}

impl ConsoleOptions {
    /// Default options.
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_host(host: &str) -> ConsoleConfig {
        ConsoleConfig {
            host: host.to_owned(),
            ..ConsoleConfig::default()
        }
    }

    #[test]
    fn defaults_are_off_on_loopback() {
        let config = ConsoleConfig::default();
        assert!(!config.enabled);
        assert_eq!(config.host, DEFAULT_HOST);
        assert_eq!(config.host_problem(), None);
    }

    #[test]
    fn hosts_are_names_or_addresses_without_ports() {
        for good in ["127.0.0.1", "localhost", "console.test", "[::1]"] {
            assert_eq!(with_host(good).host_problem(), None, "{good}");
        }
        for bad in [
            "",
            "127.0.0.1:8000",
            "*",
            ".test",
            "test.",
            "a b",
            "[]",
            "[::1",
            "evil.test/",
        ] {
            assert!(with_host(bad).host_problem().is_some(), "{bad:?}");
        }
    }
}
