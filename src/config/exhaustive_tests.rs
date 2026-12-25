//! The boot rules about the central fallback and the pool limits, over every small combination.

use super::*;
use crate::database::fails_closed;
use crate::pool::PoolLimits;

#[test]
fn a_configuration_that_boots_never_has_strict_mode_and_the_central_fallback() {
    let mut booted = 0;
    for bits in 0..8 {
        let (strict_mode, allow_central_fallback) = (bits & 1 == 0, bits & 2 == 0);
        for per_pool in 0..=4 {
            for total in 0..=9 {
                for pools in 0..=3 {
                    let config = TenancyConfig {
                        enabled: bits & 4 == 0,
                        strict_mode,
                        allow_central_fallback,
                        pool_max_connections: per_pool,
                        pool_max_total_connections: total,
                        max_active_pools: pools,
                        ..TenancyConfig::default()
                    };
                    let problems = config.problems();
                    assert_eq!(
                        problems.iter().any(|p| p.contains("CENTRAL_FALLBACK")),
                        strict_mode && allow_central_fallback
                    );
                    assert_eq!(fails_closed(&config), !allow_central_fallback);
                    let limits = PoolLimits::from_config(&config);
                    assert_eq!(
                        problems.is_empty(),
                        !(strict_mode && allow_central_fallback) && limits.is_ok(),
                        "{config:?}: {problems:?}"
                    );
                    if problems.is_empty() {
                        booted += 1;
                        assert!(fails_closed(&config) || !strict_mode);
                    }
                    if let Ok(limits) = limits {
                        let capacity = limits.pool_capacity();
                        assert!((1..=pools).contains(&capacity));
                        assert!(capacity * per_pool <= total);
                    }
                }
            }
        }
    }
    assert!(booted > 0);
}
