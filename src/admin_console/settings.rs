//! The `TENANCY_PRO_ADMIN*` settings (ADR-0013 section 12). The boot gate checks them.

use laravel::config::Section;

use super::token::AdminToken;

/// Longest accepted `TENANCY_PRO_ADMIN_IDLE`, in seconds.
pub(crate) const MAX_IDLE_SECS: u64 = 3_600;
/// Longest accepted `TENANCY_PRO_ADMIN_LIFETIME`, in seconds.
pub(crate) const MAX_LIFETIME_SECS: u64 = 86_400;
/// Largest accepted `TENANCY_PRO_ADMIN_ROW_LIMIT`.
pub(crate) const MAX_ROW_LIMIT: u64 = 200;

/// Settings of the Admin Console, read from the environment when the application starts.
#[derive(Clone, Debug, Section)]
pub struct AdminSettings {
    /// Turns the console on.
    #[env("TENANCY_PRO_ADMIN", default = false)]
    pub enabled: bool,

    /// The central domain the console answers on. May be unset when the application has exactly
    /// one central domain.
    #[env("TENANCY_PRO_ADMIN_HOST", default = "")]
    pub host: String,

    /// The server's own secret, required while the console is on: 64 hex digits from
    /// `tenancy:admin-token`. Never printed.
    #[env("TENANCY_PRO_ADMIN_TOKEN")]
    pub token: AdminToken,

    /// Addresses and networks that may reach the console, comma separated. Required outside
    /// `local` and `testing`, where an empty list means loopback only.
    #[env("TENANCY_PRO_ADMIN_ALLOW_IPS", default = "")]
    pub allow_ips: String,

    /// Proxies that may report a client, comma separated. A listed proxy must write
    /// `X-Forwarded-For` itself, appending or replacing: one that passes the header through lets
    /// the client choose its address.
    #[env("TENANCY_PRO_ADMIN_PROXIES", default = "")]
    pub proxies: String,

    /// Asks for a one-time code at sign-in. `false` only with a loopback host, loopback clients and
    /// no proxy.
    ///
    /// Warning: with `false`, any reverse proxy on the same machine that passes `Host` through
    /// makes remote callers look local, unless the application trusts that proxy: the framework
    /// removes `X-Forwarded-*` from untrusted peers before the console sees them. Keep `true` on a
    /// server with such a proxy.
    #[env("TENANCY_PRO_ADMIN_SECOND_FACTOR", default = true)]
    pub second_factor: bool,

    /// Allows the dangerous actions (restore, deletion, purge, central migrations, root logins).
    #[env("TENANCY_PRO_ADMIN_DANGEROUS", default = false)]
    pub dangerous: bool,

    /// Allows the row view.
    #[env("TENANCY_PRO_ADMIN_ROWS", default = false)]
    pub rows: bool,

    /// Rows per view, at most 200.
    #[env("TENANCY_PRO_ADMIN_ROW_LIMIT", default = 50)]
    pub row_limit: u64,

    /// Idle limit of a session in seconds, at most 3600.
    #[env("TENANCY_PRO_ADMIN_IDLE", default = 900)]
    pub idle: u64,

    /// Absolute limit of a session in seconds, at most 86400.
    #[env("TENANCY_PRO_ADMIN_LIFETIME", default = 28800)]
    pub lifetime: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_off_and_closed() {
        let settings = AdminSettings::default();
        assert!(!settings.enabled && !settings.dangerous && !settings.rows);
        assert!(settings.second_factor);
        assert!(settings.host.is_empty() && settings.allow_ips.is_empty());
        assert!(settings.proxies.is_empty());
        assert_eq!(
            (settings.row_limit, settings.idle, settings.lifetime),
            (50, 900, 28_800)
        );
    }
}
