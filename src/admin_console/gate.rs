//! The boot gate: a pure function with no framework types (ADR-0013 section 3).

use std::net::{IpAddr, Ipv6Addr};

use ipnet::IpNet;

use super::net::{self, NetworkRules};
use super::settings::{AdminSettings, MAX_IDLE_SECS, MAX_LIFETIME_SECS, MAX_ROW_LIMIT};

/// What the provider does with the console.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// `TENANCY_PRO_ADMIN` is unset or `false`: nothing is checked and nothing answers.
    Off,
    /// The console is asked for and its settings are safe.
    Mount(Box<Mount>),
    /// The console is asked for but unsafe: boot fails with this reason.
    Refuse(String),
}

/// Shortest prefix a proxy entry may have. Shorter ones, such as two `/1` halves, add up to every
/// network. An allow entry shorter than this is warned about.
const MIN_PREFIX: u8 = 8;

/// The checked values a mounted console works with.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))] // Read by the front middleware.
pub(crate) struct Mount {
    /// The one host, in lower case, without a port.
    pub(crate) host: String,
    /// Whether the host is a loopback name or address.
    pub(crate) loopback: bool,
    /// Who may connect.
    pub(crate) network: NetworkRules,
    /// The allow list holds a network shorter than `/8`: the provider warns at each boot.
    pub(crate) open_to_everyone: bool,
}

/// Decides whether the console mounts.
///
/// - `env_name` is `APP_ENV`. Anything but exactly `local` or `testing` counts as production.
/// - `app_key_works` says whether `APP_KEY` could encrypt a probe value.
pub(crate) fn decide(
    settings: &AdminSettings,
    env_name: Option<&str>,
    app_key_works: bool,
) -> Decision {
    if !settings.enabled {
        return Decision::Off;
    }
    match check(settings, env_name, app_key_works) {
        Ok(mount) => Decision::Mount(Box::new(mount)),
        Err(reason) => Decision::Refuse(format!("TENANCY_PRO_ADMIN=true is refused: {reason}")),
    }
}

fn check(
    settings: &AdminSettings,
    env_name: Option<&str>,
    app_key_works: bool,
) -> Result<Mount, String> {
    let (host, loopback) = check_host(&settings.host)?;

    let developing = matches!(env_name, Some("local" | "testing"));
    let allow = net::parse_list("TENANCY_PRO_ADMIN_ALLOW_IPS", &settings.allow_ips)?;
    let proxies = net::parse_list("TENANCY_PRO_ADMIN_PROXIES", &settings.proxies)?;
    if allow.is_empty() && !developing {
        return Err(
            "TENANCY_PRO_ADMIN_ALLOW_IPS is required outside APP_ENV local and testing".to_owned(),
        );
    }
    if let Some(proxy) = proxies.iter().find(|proxy| proxy.prefix_len() < MIN_PREFIX) {
        return Err(format!(
            "TENANCY_PRO_ADMIN_PROXIES entry {proxy} is too wide: a prefix is at least /{MIN_PREFIX}"
        ));
    }
    let everyone = |v4: bool| {
        allow
            .iter()
            .any(|net| net.prefix_len() == 0 && matches!(net, IpNet::V4(_)) == v4)
    };
    // A proxy in the allow list is accepted only when the list admits every address of both kinds.
    if !(everyone(true) && everyone(false))
        && let Some(proxy) = proxies.iter().find(|proxy| overlaps(&allow, proxy))
    {
        return Err(format!(
            "TENANCY_PRO_ADMIN_PROXIES entry {proxy} is also in TENANCY_PRO_ADMIN_ALLOW_IPS"
        ));
    }

    if !app_key_works {
        return Err("APP_KEY cannot encrypt a value".to_owned());
    }
    for (name, value, most) in [
        ("TENANCY_PRO_ADMIN_IDLE", settings.idle, MAX_IDLE_SECS),
        (
            "TENANCY_PRO_ADMIN_LIFETIME",
            settings.lifetime,
            MAX_LIFETIME_SECS,
        ),
        (
            "TENANCY_PRO_ADMIN_ROW_LIMIT",
            settings.row_limit,
            MAX_ROW_LIMIT,
        ),
    ] {
        if value == 0 || value > most {
            return Err(format!("{name} must be from 1 to {most}, not {value}"));
        }
    }

    let open_to_everyone = allow.iter().any(|net| net.prefix_len() < MIN_PREFIX);
    let allow = if allow.is_empty() {
        net::loopback_networks()
    } else {
        allow
    };
    // A loopback host proves nothing: the client writes `Host`. Without a second factor only
    // loopback clients may connect, with no proxy to speak for anybody else.
    if !settings.second_factor {
        let local = net::loopback_networks();
        let only_loopback = allow
            .iter()
            .all(|net| local.iter().any(|own| own.contains(net)));
        if !loopback || !only_loopback || !proxies.is_empty() {
            return Err(
                "TENANCY_PRO_ADMIN_SECOND_FACTOR=false needs a loopback TENANCY_PRO_ADMIN_HOST, \
                 only loopback entries in TENANCY_PRO_ADMIN_ALLOW_IPS and no \
                 TENANCY_PRO_ADMIN_PROXIES"
                    .to_owned(),
            );
        }
    }
    Ok(Mount {
        host,
        loopback,
        network: NetworkRules { allow, proxies },
        open_to_everyone,
    })
}

/// Two networks are either nested or apart, so containment either way is overlap.
fn overlaps(networks: &[IpNet], other: &IpNet) -> bool {
    networks
        .iter()
        .any(|net| net.contains(other) || other.contains(net))
}

/// The host in lower case and whether it is loopback: a DNS name, a loopback IPv4 address or a
/// bracketed loopback IPv6 address.
fn check_host(host: &str) -> Result<(String, bool), String> {
    let refused = || {
        format!(
            "TENANCY_PRO_ADMIN_HOST must be one host name, or a loopback address, without a \
             scheme, port, path or wildcard, not {host:?}"
        )
    };
    if host.is_empty() {
        return Err("TENANCY_PRO_ADMIN_HOST is required".to_owned());
    }
    let host = host.to_ascii_lowercase();
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return match inner.parse::<Ipv6Addr>() {
            Ok(address) if address.is_loopback() => Ok((host, true)),
            _ => Err(refused()),
        };
    }
    let label = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if host.len() > 253 || !host.split('.').all(label) {
        return Err(refused());
    }
    // Digits and dots are an address to a browser, so it must be a real loopback one.
    if host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return match host.parse::<IpAddr>() {
            Ok(address) if address.is_loopback() => Ok((host, true)),
            _ => Err(refused()),
        };
    }
    let loopback = host == "localhost";
    Ok((host, loopback))
}

#[cfg(test)]
#[path = "gate_exhaustive_tests.rs"]
mod exhaustive_tests;
#[cfg(test)]
#[path = "gate_tests.rs"]
mod tests;
