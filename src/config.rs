//! Tenancy configuration as a framework configuration section (`laravel::config`).
//!
//! Each field reads its `TENANCY_PRO_*` variable, so the names match the PHP package where they overlap.
//! Validation happens at boot. The application does not start with an invalid configuration.

use std::time::Duration;

use laravel::config::Section;
use laravel::time::ExactDuration;

use crate::registry::RegistryConfig;
use crate::resolver::ResolverKind;

/// Longest accepted `TENANCY_PRO_CACHE_TTL` and `TENANCY_PRO_NEGATIVE_CACHE_TTL`, in seconds (one
/// day). The positive TTL bounds how long another process can serve a tenant after it was
/// suspended, so it stays short; the cache also refuses lifetimes over 1000 years by panicking.
pub const MAX_CACHE_TTL_SECS: u64 = 86_400;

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
    /// When off (the default), the provider points the default connection at an unregistered
    /// sentinel at boot, so a query outside a tenant scope fails instead of reaching the central
    /// database ([`crate::database::fail_closed`], security review M1).
    #[env("TENANCY_PRO_ALLOW_CENTRAL_FALLBACK", default = false)]
    pub allow_central_fallback: bool,

    /// How a request names its tenant: `domain`, `path`, `header`, `query` or `origin`. Pass
    /// [`resolver_kind`](Self::resolver_kind) to [`resolver::build`](crate::resolver::build).
    #[env("TENANCY_PRO_RESOLVER", default = "domain")]
    pub resolver: String,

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

    /// How long a resolved tenant stays in the registry cache. `0` turns the positive cache off.
    #[env("TENANCY_PRO_CACHE_TTL", seconds, default = 300)]
    pub cache_ttl: ExactDuration,

    /// How long a host that matched no tenant is remembered. Keeps unknown hosts from hitting the
    /// database. `0` turns the negative cache off.
    #[env("TENANCY_PRO_NEGATIVE_CACHE_TTL", seconds, default = 60)]
    pub negative_cache_ttl: ExactDuration,

    /// Entries the registry may hold, in the tenant cache and in the unknown-host cache each.
    #[env("TENANCY_PRO_CACHE_MAX_ENTRIES", default = 10000)]
    pub cache_max_entries: u64,
}

impl TenancyConfig {
    /// The request-path registry cache settings (`TENANCY_PRO_CACHE_TTL`,
    /// `TENANCY_PRO_NEGATIVE_CACHE_TTL`, `TENANCY_PRO_CACHE_MAX_ENTRIES`).
    pub fn registry_config(&self) -> RegistryConfig {
        RegistryConfig {
            max_entries: self.cache_max_entries,
            ttl: Duration::from(self.cache_ttl),
            negative_max_entries: self.cache_max_entries,
            negative_ttl: Duration::from(self.negative_cache_ttl),
        }
    }

    /// The strategy named by `TENANCY_PRO_RESOLVER`. An unknown name is an error, never a
    /// fallback to another strategy.
    pub fn resolver_kind(&self) -> Result<ResolverKind, String> {
        self.resolver.parse()
    }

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
        if self.cache_ttl.as_secs() > MAX_CACHE_TTL_SECS
            || self.negative_cache_ttl.as_secs() > MAX_CACHE_TTL_SECS
        {
            problems.push(format!(
                "TENANCY_PRO_CACHE_TTL and TENANCY_PRO_NEGATIVE_CACHE_TTL must be at most {MAX_CACHE_TTL_SECS} seconds"
            ));
        }
        if let Err(problem) = self.resolver_kind() {
            problems.push(problem);
        }
        problems
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FALLBACK_PROBLEM: &str =
        "TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true is refused while TENANCY_PRO_STRICT_MODE=true";

    #[test]
    fn central_fallback_is_refused_in_strict_mode_and_drives_fail_closed() {
        let strict_fallback = TenancyConfig {
            allow_central_fallback: true,
            ..TenancyConfig::default()
        };
        assert_eq!(
            strict_fallback.problems(),
            vec![FALLBACK_PROBLEM.to_owned()]
        );
        let lax_fallback = TenancyConfig {
            strict_mode: false,
            ..strict_fallback
        };
        assert!(lax_fallback.problems().is_empty());
        assert!(!crate::database::fails_closed(&lax_fallback));
        assert!(crate::database::fails_closed(&TenancyConfig::default()));
    }

    #[test]
    fn cache_settings_become_the_registry_config() {
        let config = TenancyConfig {
            cache_ttl: Duration::from_secs(120).into(),
            negative_cache_ttl: Duration::from_secs(5).into(),
            cache_max_entries: 42,
            ..TenancyConfig::default()
        };
        assert_eq!(
            config.registry_config(),
            RegistryConfig {
                max_entries: 42,
                ttl: Duration::from_secs(120),
                negative_max_entries: 42,
                negative_ttl: Duration::from_secs(5),
            }
        );
        let defaults = TenancyConfig::default().registry_config();
        assert_eq!(defaults.ttl, Duration::from_secs(300));
        assert_eq!(defaults.negative_ttl, Duration::from_secs(60));
        assert_eq!(defaults.max_entries, 10_000);
    }

    #[test]
    fn cache_ttls_longer_than_a_day_are_refused() {
        let day = Duration::from_secs(MAX_CACHE_TTL_SECS);
        let at_limit = TenancyConfig {
            cache_ttl: day.into(),
            negative_cache_ttl: day.into(),
            ..TenancyConfig::default()
        };
        assert!(at_limit.problems().is_empty());
        for (ttl, negative) in [(day + Duration::from_secs(1), day), (day, day * 2)] {
            let over = TenancyConfig {
                cache_ttl: ttl.into(),
                negative_cache_ttl: negative.into(),
                ..TenancyConfig::default()
            };
            assert_eq!(over.problems().len(), 1, "{ttl:?} {negative:?}");
        }
    }

    #[test]
    fn resolver_defaults_to_domain_and_an_unknown_name_is_refused() {
        assert_eq!(
            TenancyConfig::default().resolver_kind(),
            Ok(ResolverKind::Domain)
        );
        let header = TenancyConfig {
            resolver: "header".to_owned(),
            ..TenancyConfig::default()
        };
        assert!(header.problems().is_empty());
        assert_eq!(header.resolver_kind(), Ok(ResolverKind::Header));
        for bad in ["", "Domain", "subdomain"] {
            let config = TenancyConfig {
                resolver: bad.to_owned(),
                ..TenancyConfig::default()
            };
            let problems = config.problems();
            assert_eq!(problems.len(), 1, "{bad:?}");
            assert!(problems[0].contains("TENANCY_PRO_RESOLVER"), "{bad:?}");
        }
    }
}
