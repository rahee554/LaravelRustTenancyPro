//! The real boot gate over every combination of the settings below, against the rules of ADR-0013
//! section 3 written out again. `proofs/gate_proof.py` proves the same for classes of settings.

use super::*;

struct Host {
    text: &'static str,
    plain: bool,
    loopback: bool,
}

const fn host(text: &'static str, plain: bool, loopback: bool) -> Host {
    Host {
        text,
        plain,
        loopback,
    }
}

const HOSTS: [Host; 9] = [
    host("Admin.Example.com", true, false),
    host("LOCALHOST", true, true),
    host("127.0.0.1", true, true),
    host("[::1]", true, true),
    host("", false, false),
    host("10.0.0.1", false, false),
    host("[::2]", false, false),
    host("*.example.com", false, false),
    host("admin.example.com:80", false, false),
];

struct Allow {
    text: &'static str,
    parses: bool,
    /// Only this machine; what an empty list means too.
    loopback: bool,
    wide: bool,
    everybody: bool,
    /// The entries of `PROXIES` that lie inside the list.
    holds: &'static [&'static str],
}

const NARROW: Allow = Allow {
    text: "203.0.113.0/24",
    parses: true,
    loopback: false,
    wide: false,
    everybody: false,
    holds: &[],
};

const ALLOW: [Allow; 9] = [
    NARROW,
    Allow {
        text: "",
        loopback: true,
        ..NARROW
    },
    Allow {
        text: "127.0.0.1, ::1",
        loopback: true,
        holds: &["127.0.0.1"],
        ..NARROW
    },
    Allow {
        text: "10.0.0.0/24",
        holds: &["10.0.0.5"],
        ..NARROW
    },
    Allow {
        text: "8.0.0.0/5",
        wide: true,
        holds: &["10.0.0.5"],
        ..NARROW
    },
    Allow {
        text: "0.0.0.0/0",
        wide: true,
        holds: &["10.0.0.5", "127.0.0.1"],
        ..NARROW
    },
    Allow {
        text: "0.0.0.0/0, ::/0",
        wide: true,
        everybody: true,
        ..NARROW
    },
    Allow {
        text: "office",
        parses: false,
        ..NARROW
    },
    Allow {
        text: "::ffff:10.0.0.1",
        parses: false,
        ..NARROW
    },
];

/// The text, and whether an entry of a proxy list may look like that.
const PROXIES: [(&str, bool); 5] = [
    ("", true),
    ("10.0.0.5", true),
    ("127.0.0.1", true),
    ("10.0.0.0/7", false),
    ("proxy.internal", false),
];

const ENVS: [Option<&str>; 5] = [
    Some("production"),
    Some("local"),
    Some("testing"),
    Some("Local"),
    None,
];

/// Idle, lifetime and row limit, and whether all three are in range.
const LIMITS: [(u64, u64, u64, bool); 9] = [
    (900, 28_800, 50, true),
    (1, 1, 1, true),
    (MAX_IDLE_SECS, MAX_LIFETIME_SECS, MAX_ROW_LIMIT, true),
    (0, 28_800, 50, false),
    (MAX_IDLE_SECS + 1, 28_800, 50, false),
    (900, 0, 50, false),
    (900, MAX_LIFETIME_SECS + 1, 50, false),
    (900, 28_800, 0, false),
    (900, 28_800, MAX_ROW_LIMIT + 1, false),
];

#[test]
fn the_console_mounts_exactly_when_every_rule_holds() {
    let (mut mounted, mut refused) = (0, 0);
    for host in &HOSTS {
        for allow in &ALLOW {
            for (proxies, proxies_fine) in PROXIES {
                for (idle, lifetime, row_limit, in_range) in LIMITS {
                    for bits in 0..8 {
                        let (enabled, key, second_factor) =
                            (bits & 1 == 0, bits & 2 == 0, bits & 4 == 0);
                        let settings = AdminSettings {
                            enabled,
                            host: host.text.to_owned(),
                            allow_ips: allow.text.to_owned(),
                            proxies: proxies.to_owned(),
                            second_factor,
                            row_limit,
                            idle,
                            lifetime,
                            ..AdminSettings::default()
                        };
                        for env in ENVS {
                            let developing = env == Some("local") || env == Some("testing");
                            let this_machine =
                                host.loopback && allow.loopback && proxies.is_empty();
                            let rules = [
                                host.plain,
                                allow.parses,
                                proxies_fine,
                                developing || !allow.text.is_empty(),
                                allow.everybody || !allow.holds.contains(&proxies),
                                key,
                                in_range,
                                second_factor || this_machine,
                            ];
                            let safe = rules.iter().all(|holds| *holds);
                            match decide(&settings, env, key) {
                                Decision::Off => assert!(!enabled),
                                Decision::Refuse(why) => {
                                    assert!(enabled && !safe, "{settings:?} {env:?}: {why}");
                                    refused += 1;
                                }
                                Decision::Mount(mount) => {
                                    assert!(enabled && safe, "{settings:?} {env:?} mounted");
                                    assert_eq!(mount.host, host.text.to_ascii_lowercase());
                                    assert_eq!(mount.loopback, host.loopback);
                                    assert_eq!(mount.open_to_everyone, allow.wide);
                                    assert!(!mount.network.allow.is_empty());
                                    mounted += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(mounted > 0 && refused > 0);
    let combinations = HOSTS.len() * ALLOW.len() * PROXIES.len() * LIMITS.len() * ENVS.len() * 4;
    assert_eq!(mounted + refused, combinations);
}

/// Every text of up to four of these characters. An address that is accepted is loopback, and none
/// is that short, so what is accepted here is a name.
#[test]
fn every_short_host_text_is_a_plain_name_or_refused() {
    const CHARS: [char; 10] = ['a', '1', '-', '.', ':', '/', '*', '[', ']', ' '];
    let mut texts = vec![String::new()];
    let mut start = 0;
    for _ in 0..4 {
        let end = texts.len();
        for i in start..end {
            for c in CHARS {
                let next = format!("{}{c}", texts[i]);
                texts.push(next);
            }
        }
        start = end;
    }
    assert_eq!(texts.len(), 11_111);
    for text in &texts {
        let named = text.contains(['a', '-'])
            && text.chars().all(|c| matches!(c, 'a' | '1' | '-' | '.'))
            && !format!(".{text}.").contains("..")
            && !format!(".{text}.").contains(".-")
            && !format!(".{text}.").contains("-.");
        let expected = named.then(|| (text.clone(), false));
        assert_eq!(check_host(text).ok(), expected, "{text:?}");
    }
}
