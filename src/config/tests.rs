//! Tests for the configuration section (split from config.rs to keep files under 300 lines).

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
    for bad in ["", "Domain", "Subdomain"] {
        let config = TenancyConfig {
            resolver: bad.to_owned(),
            ..TenancyConfig::default()
        };
        let problems = config.problems();
        assert_eq!(problems.len(), 1, "{bad:?}");
        assert!(problems[0].contains("TENANCY_PRO_RESOLVER"), "{bad:?}");
    }
}

#[test]
fn the_subdomain_strategy_without_a_base_domain_is_a_boot_problem() {
    for base_domains in ["", " , "] {
        let config = TenancyConfig {
            resolver: "subdomain".to_owned(),
            base_domains: base_domains.to_owned(),
            ..TenancyConfig::default()
        };
        let problems = config.problems();
        assert_eq!(problems.len(), 1, "{base_domains:?}");
        assert!(problems[0].contains("TENANCY_PRO_BASE_DOMAINS"));
    }
    let config = TenancyConfig {
        resolver: "subdomain".to_owned(),
        base_domains: "example.com".to_owned(),
        ..TenancyConfig::default()
    };
    assert!(config.problems().is_empty());
}

#[test]
fn the_resolver_settings_become_the_resolver_options() {
    let config = TenancyConfig {
        base_domains: "Example.com".to_owned(),
        reserved_names: "billing".to_owned(),
        ..TenancyConfig::default()
    };
    let options = config.resolver_options().expect("valid settings");
    assert_eq!(options.base_domains[0].as_str(), "example.com");
    assert!(options.reserved_names.contains("billing"));
    assert!(options.reserved_names.contains("www"));
    let replaced = TenancyConfig {
        reserved_names_replace: true,
        ..config
    };
    let options = replaced.resolver_options().expect("valid settings");
    assert!(options.reserved_names.contains("billing"));
    assert!(!options.reserved_names.contains("www"));
    let bad = TenancyConfig {
        base_domains: "*.example.com".to_owned(),
        ..TenancyConfig::default()
    };
    assert_eq!(bad.problems().len(), 1);
}
