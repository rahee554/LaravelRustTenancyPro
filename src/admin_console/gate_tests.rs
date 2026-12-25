//! One test per row of the refusal list in ADR-0013 section 3.

use super::*;

fn safe() -> AdminSettings {
    AdminSettings {
        enabled: true,
        host: "admin.example.com".to_owned(),
        allow_ips: "203.0.113.0/24".to_owned(),
        ..AdminSettings::default()
    }
}

fn production(settings: &AdminSettings) -> Decision {
    decide(settings, Some("production"), true)
}

fn refused(decision: Decision, setting: &str) {
    match decision {
        Decision::Refuse(reason) => assert!(reason.contains(setting), "{setting}: {reason}"),
        other => panic!("expected a refusal naming {setting}, got {other:?}"),
    }
}

fn mount(decision: Decision) -> Mount {
    match decision {
        Decision::Mount(mount) => *mount,
        other => panic!("expected a mount, got {other:?}"),
    }
}

#[test]
fn off_checks_nothing() {
    let broken = AdminSettings {
        allow_ips: "nonsense".to_owned(),
        idle: 0,
        ..AdminSettings::default()
    };
    assert_eq!(decide(&broken, None, false), Decision::Off);
}

#[test]
fn safe_settings_mount() {
    let mounted = mount(production(&safe()));
    assert_eq!(mounted.host, "admin.example.com");
    assert!(!mounted.loopback && !mounted.open_to_everyone);
}

#[test]
fn row_host_missing_or_not_a_plain_host() {
    for host in [
        "",
        "https://admin.example.com",
        "admin.example.com:8443",
        "admin.example.com/x",
        "*.example.com",
        "*",
        "admin.example.com.",
        "a b",
        "10.0.0.1",
        "0.0.0.0",
        "127.1",
        "[2001:db8::1]",
        "::1",
    ] {
        let settings = AdminSettings {
            host: host.to_owned(),
            ..safe()
        };
        refused(production(&settings), "TENANCY_PRO_ADMIN_HOST");
    }
    for host in ["localhost", "LocalHost", "127.0.0.1", "[::1]"] {
        let settings = AdminSettings {
            host: host.to_owned(),
            ..safe()
        };
        assert!(mount(production(&settings)).loopback, "{host}");
    }
}

#[test]
fn row_allow_list_required_outside_local_and_testing() {
    let settings = AdminSettings {
        allow_ips: String::new(),
        ..safe()
    };
    for env in [Some("production"), Some("staging"), Some("Local"), None] {
        refused(decide(&settings, env, true), "TENANCY_PRO_ADMIN_ALLOW_IPS");
    }
    for env in ["local", "testing"] {
        let mounted = mount(decide(&settings, Some(env), true));
        assert_eq!(mounted.network.allow, net::loopback_networks(), "{env}");
    }
}

#[test]
fn every_network_mounts_and_is_flagged_for_a_warning() {
    let settings = AdminSettings {
        allow_ips: "0.0.0.0/0,::/0".to_owned(),
        proxies: "10.0.0.5".to_owned(),
        ..safe()
    };
    assert!(mount(production(&settings)).open_to_everyone);
}

#[test]
fn row_entry_that_is_not_an_address() {
    for (allow_ips, proxies, setting) in [
        ("203.0.113.0/24,office", "", "TENANCY_PRO_ADMIN_ALLOW_IPS"),
        ("203.0.113.0/24", "*", "TENANCY_PRO_ADMIN_PROXIES"),
    ] {
        let settings = AdminSettings {
            allow_ips: allow_ips.to_owned(),
            proxies: proxies.to_owned(),
            ..safe()
        };
        refused(production(&settings), setting);
    }
}

#[test]
fn row_proxy_also_in_the_allow_list() {
    for (allow_ips, proxies) in [
        ("203.0.113.0/24", "203.0.113.5"),
        ("203.0.113.5", "203.0.113.0/24"),
        ("0.0.0.0/0", "10.0.0.5"),
        ("203.0.113.0/24", "0.0.0.0/0"),
    ] {
        let settings = AdminSettings {
            allow_ips: allow_ips.to_owned(),
            proxies: proxies.to_owned(),
            ..safe()
        };
        refused(production(&settings), "TENANCY_PRO_ADMIN_PROXIES");
    }
}

#[test]
fn row_second_factor_off_needs_loopback_clients_and_no_proxy() {
    let off = |host: &str, allow_ips: &str, proxies: &str| AdminSettings {
        second_factor: false,
        host: host.to_owned(),
        allow_ips: allow_ips.to_owned(),
        proxies: proxies.to_owned(),
        ..safe()
    };
    for (host, allow_ips, proxies) in [
        ("admin.example.com", "127.0.0.1,::1", ""),
        // The client writes `Host`, so a loopback host does not make a remote client local.
        ("localhost", "203.0.113.0/24", ""),
        ("localhost", "127.0.0.1,203.0.113.9", ""),
        ("localhost", "126.0.0.0/7", ""),
        ("localhost", "127.0.0.1", "10.0.0.5"),
    ] {
        let settings = off(host, allow_ips, proxies);
        refused(production(&settings), "TENANCY_PRO_ADMIN_SECOND_FACTOR");
    }
    mount(production(&off("localhost", "127.0.0.1,::1", "")));
    mount(decide(&off("127.0.0.1", "", ""), Some("local"), true));
}

#[test]
fn mapped_ipv6_entries_are_refused() {
    for (allow_ips, proxies, setting) in [
        ("::ffff:203.0.113.0/120", "", "TENANCY_PRO_ADMIN_ALLOW_IPS"),
        ("::ffff:203.0.113.9", "", "TENANCY_PRO_ADMIN_ALLOW_IPS"),
        (
            "203.0.113.0/24",
            "::ffff:10.0.0.5",
            "TENANCY_PRO_ADMIN_PROXIES",
        ),
    ] {
        let settings = AdminSettings {
            allow_ips: allow_ips.to_owned(),
            proxies: proxies.to_owned(),
            ..safe()
        };
        let decision = production(&settings);
        if let Decision::Refuse(reason) = &decision {
            assert!(reason.contains("write it as IPv4"), "{reason}");
        }
        refused(decision, setting);
    }
}

#[test]
fn wide_prefixes_are_refused_for_proxies_and_flagged_for_the_allow_list() {
    for proxies in ["0.0.0.0/1,128.0.0.0/1", "10.0.0.0/7", "::/1,8000::/1"] {
        let settings = AdminSettings {
            proxies: proxies.to_owned(),
            ..safe()
        };
        refused(production(&settings), "TENANCY_PRO_ADMIN_PROXIES");
    }
    let halves = AdminSettings {
        allow_ips: "0.0.0.0/1,128.0.0.0/1".to_owned(),
        ..safe()
    };
    assert!(mount(production(&halves)).open_to_everyone);
    let narrow = AdminSettings {
        allow_ips: "10.0.0.0/8".to_owned(),
        ..safe()
    };
    assert!(!mount(production(&narrow)).open_to_everyone);
}

#[test]
fn row_app_key_cannot_encrypt() {
    refused(decide(&safe(), Some("production"), false), "APP_KEY");
}

#[test]
fn row_limit_zero_or_above_its_maximum() {
    type Set = fn(&mut AdminSettings, u64);
    let limits: [(&str, Set, u64); 3] = [
        ("TENANCY_PRO_ADMIN_IDLE", |s, v| s.idle = v, MAX_IDLE_SECS),
        (
            "TENANCY_PRO_ADMIN_LIFETIME",
            |s, v| s.lifetime = v,
            MAX_LIFETIME_SECS,
        ),
        (
            "TENANCY_PRO_ADMIN_ROW_LIMIT",
            |s, v| s.row_limit = v,
            MAX_ROW_LIMIT,
        ),
    ];
    for (name, set, most) in limits {
        for bad in [0, most + 1] {
            let mut settings = safe();
            set(&mut settings, bad);
            refused(production(&settings), name);
        }
        let mut settings = safe();
        set(&mut settings, most);
        mount(production(&settings));
    }
}
