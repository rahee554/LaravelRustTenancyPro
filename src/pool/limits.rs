//! Pool limits and their validation.

use std::fmt;

/// Pool limits. Build them with [`PoolLimits::new`], which applies the same checks as the boot
/// validation in `TenancyConfig::problems`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolLimits {
    max_connections: u32,
    max_total_connections: u32,
    max_active_pools: u32,
}

/// Why a set of pool limits was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PoolLimitsError {
    /// `TENANCY_PRO_POOL_MAX_CONNECTIONS` is 0.
    NoConnectionsPerPool,
    /// `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` is smaller than one pool.
    TotalBelowOnePool,
    /// `TENANCY_PRO_MAX_ACTIVE_POOLS` is 0.
    NoActivePools,
}

impl fmt::Display for PoolLimitsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoConnectionsPerPool => "TENANCY_PRO_POOL_MAX_CONNECTIONS must be at least 1",
            Self::TotalBelowOnePool => {
                "TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS must be at least TENANCY_PRO_POOL_MAX_CONNECTIONS"
            }
            Self::NoActivePools => "TENANCY_PRO_MAX_ACTIVE_POOLS must be at least 1",
        })
    }
}

impl std::error::Error for PoolLimitsError {}

impl PoolLimits {
    /// Checks and builds the limits: connections per tenant pool, connections across all tenant
    /// pools, and tenant pools open at once.
    pub fn new(
        max_connections: u32,
        max_total_connections: u32,
        max_active_pools: u32,
    ) -> Result<Self, PoolLimitsError> {
        if max_connections == 0 {
            return Err(PoolLimitsError::NoConnectionsPerPool);
        }
        if max_total_connections < max_connections {
            return Err(PoolLimitsError::TotalBelowOnePool);
        }
        if max_active_pools == 0 {
            return Err(PoolLimitsError::NoActivePools);
        }
        Ok(Self {
            max_connections,
            max_total_connections,
            max_active_pools,
        })
    }

    /// Reads `TENANCY_PRO_POOL_MAX_CONNECTIONS`, `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` and
    /// `TENANCY_PRO_MAX_ACTIVE_POOLS` from the tenancy configuration.
    #[cfg(feature = "laravel")]
    pub fn from_config(config: &crate::config::TenancyConfig) -> Result<Self, PoolLimitsError> {
        Self::new(
            config.pool_max_connections,
            config.pool_max_total_connections,
            config.max_active_pools,
        )
    }

    /// Physical connections one tenant pool may open.
    pub fn max_connections(&self) -> u32 {
        self.max_connections
    }

    /// Physical connections all tenant pools may open together.
    pub fn max_total_connections(&self) -> u32 {
        self.max_total_connections
    }

    /// Tenant pools that may be registered at once.
    pub fn max_active_pools(&self) -> u32 {
        self.max_active_pools
    }

    /// How many pools fit both limits.
    pub fn pool_capacity(&self) -> u32 {
        self.max_active_pools
            .min(self.max_total_connections / self.max_connections)
    }
}
