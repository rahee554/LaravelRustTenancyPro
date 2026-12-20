//! Tenancy configuration as a framework configuration section (`laravel::config`).
//!
//! Each field reads its `TENANCY_PRO_*` variable, so the names match the PHP package where they overlap.
//! Validation happens at boot. The application does not start with an invalid configuration.

use laravel::config::Section;
use laravel::time::ExactDuration;

/// Settings for tenancy, read from the environment when the application starts.
#[derive(Clone, Debug, Section)]
pub struct TenancyConfig {
    /// Turns tenancy on. When off, no tenant is resolved and tenant routes answer 404.
    #[env("TENANCY_PRO_ENABLED", default = true)]
    pub enabled: bool,

    /// Requests without a tenant fail closed. The central database is never used silently.
    #[env("TENANCY_PRO_STRICT_MODE", default = true)]
    pub strict_mode: bool,

    /// Allows requests with no tenant to use the central database. Refused while strict mode is on.
    #[env("TENANCY_PRO_ALLOW_CENTRAL_FALLBACK", default = false)]
    pub allow_central_fallback: bool,

    /// Prefix for tenant database names.
    #[env("TENANCY_PRO_DB_PREFIX", default = "tenant_")]
    pub db_prefix: String,

    /// Connections one tenant pool may open.
    #[env("TENANCY_PRO_POOL_MAX_CONNECTIONS", default = 3)]
    pub pool_max_connections: u32,

    /// Connections all tenant pools may open together.
    #[env("TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS", default = 300)]
    pub pool_max_total_connections: u32,

    /// Tenant pools that may be open at once. The least recently used idle pool is closed first.
    #[env("TENANCY_PRO_MAX_ACTIVE_POOLS", default = 100)]
    pub max_active_pools: u32,

    /// How long a tenant pool may stay idle before it is closed.
    #[env("TENANCY_PRO_POOL_IDLE_TIMEOUT", seconds, default = 300)]
    pub pool_idle_timeout: ExactDuration,

    /// How long a request waits for a connection from its tenant pool.
    #[env("TENANCY_PRO_POOL_ACQUIRE_TIMEOUT", seconds, default = 10)]
    pub pool_acquire_timeout: ExactDuration,

    /// How long a resolved tenant stays in the registry cache.
    #[env("TENANCY_PRO_CACHE_TTL", seconds, default = 300)]
    pub cache_ttl: ExactDuration,

    /// How long a host that matched no tenant is remembered. Keeps unknown hosts from hitting the database.
    #[env("TENANCY_PRO_NEGATIVE_CACHE_TTL", seconds, default = 60)]
    pub negative_cache_ttl: ExactDuration,

    /// Tenant entries the registry cache may hold.
    #[env("TENANCY_PRO_CACHE_MAX_ENTRIES", default = 10000)]
    pub cache_max_entries: u64,
}

impl TenancyConfig {
    /// Checks the values that the framework's types cannot. Returns every problem found.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.strict_mode && self.allow_central_fallback {
            problems.push(
                "TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true is refused while TENANCY_PRO_STRICT_MODE=true".to_owned(),
            );
        }
        if self.pool_max_connections == 0 {
            problems.push("TENANCY_PRO_POOL_MAX_CONNECTIONS must be at least 1".to_owned());
        }
        if self.pool_max_total_connections < self.pool_max_connections {
            problems.push(
                "TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS must be at least TENANCY_PRO_POOL_MAX_CONNECTIONS".to_owned(),
            );
        }
        if self.max_active_pools == 0 {
            problems.push("TENANCY_PRO_MAX_ACTIVE_POOLS must be at least 1".to_owned());
        }
        if self.cache_max_entries == 0 {
            problems.push("TENANCY_PRO_CACHE_MAX_ENTRIES must be at least 1".to_owned());
        }
        // The prefix becomes part of a database name, so it passes the same identifier rule
        // (SEC-001). It may be empty; the full name is validated again by `DatabaseName`.
        if self.db_prefix.len() > 32
            || (!self.db_prefix.is_empty()
                && crate::identifiers::validate_identifier(&self.db_prefix).is_err())
        {
            problems.push(
                "TENANCY_PRO_DB_PREFIX must be at most 32 characters of [A-Za-z0-9_] and must not name a MySQL system schema".to_owned(),
            );
        }
        problems
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX_PROBLEM: &str = "TENANCY_PRO_DB_PREFIX must be at most 32 characters of [A-Za-z0-9_] and must not name a MySQL system schema";

    /// The `Section` derive generates `Default` from the `#[env(..., default = ...)]` values.
    fn with_prefix(prefix: &str) -> TenancyConfig {
        TenancyConfig {
            db_prefix: prefix.to_owned(),
            ..TenancyConfig::default()
        }
    }

    #[test]
    fn db_prefix_rejects_system_schemas_and_long_values() {
        for bad in ["mysql".to_owned(), "Sys".to_owned(), "a".repeat(33)] {
            assert_eq!(
                with_prefix(&bad).problems(),
                vec![PREFIX_PROBLEM.to_owned()],
                "{bad}"
            );
        }
    }

    #[test]
    fn db_prefix_accepts_default_and_empty() {
        assert!(with_prefix("tenant_").problems().is_empty());
        assert!(with_prefix("").problems().is_empty());
        assert!(TenancyConfig::default().problems().is_empty());
    }
}
