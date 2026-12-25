//! Tenancy configuration as a framework configuration section (`laravel::config`).
//!
//! Each field reads its `TENANCY_PRO_*` variable, so the names match the PHP package where they overlap.
//! Validation happens at boot. The application does not start with an invalid configuration.

use std::time::Duration;

use laravel::config::Section;
use laravel::time::ExactDuration;

use crate::registry::RegistryConfig;
use crate::resolver::{ResolverKind, ResolverOptions};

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

    /// How a request names its tenant: `domain`, `subdomain`, `path`, `header`, `query` or
    /// `origin`. Pass [`resolver_kind`](Self::resolver_kind) and
    /// [`resolver_options`](Self::resolver_options) to
    /// [`resolver::build_with`](crate::resolver::build_with).
    #[env("TENANCY_PRO_RESOLVER", default = "domain")]
    pub resolver: String,

    /// Comma-separated base domains of the subdomain strategy, such as `example.com`. Required by
    /// that strategy.
    #[env("TENANCY_PRO_BASE_DOMAINS", default = "")]
    pub base_domains: String,

    /// Comma-separated names the path and subdomain strategies never turn into a tenant, added to
    /// [`DEFAULT_RESERVED_NAMES`](crate::resolver::DEFAULT_RESERVED_NAMES).
    #[env("TENANCY_PRO_RESERVED_NAMES", default = "")]
    pub reserved_names: String,

    /// Makes `TENANCY_PRO_RESERVED_NAMES` replace the default reserved names.
    #[env("TENANCY_PRO_RESERVED_NAMES_REPLACE", default = false)]
    pub reserved_names_replace: bool,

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

    /// A tenant's database is used only when it is marked as that tenant's
    /// ([`crate::identity`]). Turn it on once `tenant:mark` has marked every tenant.
    #[env("TENANCY_PRO_DATABASE_IDENTITY", default = false)]
    pub database_identity: bool,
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

    /// The base domains and reserved names for
    /// [`resolver::build_with`](crate::resolver::build_with). An invalid entry is an error.
    pub fn resolver_options(&self) -> Result<ResolverOptions, String> {
        ResolverOptions::from_lists(
            &self.base_domains,
            &self.reserved_names,
            self.reserved_names_replace,
        )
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
        let kind = self.resolver_kind();
        if let Err(problem) = &kind {
            problems.push(problem.clone());
        }
        match self.resolver_options() {
            Err(problem) => problems.push(problem),
            Ok(options) => {
                if kind == Ok(ResolverKind::Subdomain) && options.base_domains.is_empty() {
                    problems.push(
                        "TENANCY_PRO_RESOLVER=subdomain needs TENANCY_PRO_BASE_DOMAINS".to_owned(),
                    );
                }
            }
        }
        problems
    }
}

#[cfg(test)]
mod exhaustive_tests;
#[cfg(test)]
mod tests;
