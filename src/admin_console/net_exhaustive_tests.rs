//! The network rules over whole address ranges and over every short `X-Forwarded-For` chain.

use std::net::Ipv4Addr;

use super::*;

fn rules(allow: &str, proxies: &str) -> NetworkRules {
    NetworkRules {
        allow: parse_list("A", allow).expect("valid"),
        proxies: parse_list("P", proxies).expect("valid"),
    }
}

fn direct(rules: &NetworkRules, peer: IpAddr) -> bool {
    rules.admits(Some(peer), std::iter::empty()).is_ok()
}

/// Whether `a` and `b` agree in the first `bits` of their eight bits.
fn agree(a: u8, b: u8, bits: u32) -> bool {
    u32::from(a) >> (8 - bits) == u32::from(b) >> (8 - bits)
}

#[test]
fn a_prefix_admits_exactly_its_own_addresses() {
    for net in [0u8, 1, 64, 127, 128, 200, 255] {
        for bits in 0..=8 {
            let last = rules(&format!("203.0.113.{net}/{}", 24 + bits), "");
            let first = rules(&format!("{net}.0.0.0/{bits}"), "");
            let v6 = rules(&format!("2001:db8::{net:x}/{}", 120 + bits), "");
            for n in 0..=u8::MAX {
                let inside = agree(n, net, bits);
                let address = Ipv4Addr::new(203, 0, 113, n);
                assert_eq!(direct(&last, address.into()), inside, "{address} {bits}");
                // The same address as a server that listens on `::` reports it.
                let mapped = address.to_ipv6_mapped();
                assert_eq!(direct(&last, mapped.into()), inside, "{mapped} {bits}");
                assert!(!direct(&last, Ipv4Addr::new(203, 0, 112, n).into()));

                let address = Ipv4Addr::new(n, 1, 2, 3);
                assert_eq!(direct(&first, address.into()), inside, "{address} {bits}");

                let address: IpAddr = format!("2001:db8::{n:x}").parse().expect("an address");
                assert_eq!(direct(&v6, address), inside, "{address} {bits}");
                assert!(!direct(&first, address) && !direct(&v6, Ipv4Addr::new(n, 1, 2, 3).into()));
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Hop {
    Proxy,
    Client,
    Stranger,
    Unspecified,
    Garbage,
}

const HOPS: [(Hop, &str); 5] = [
    (Hop::Proxy, "10.0.0.5"),
    (Hop::Client, "203.0.113.9"),
    (Hop::Stranger, "198.51.100.1"),
    (Hop::Unspecified, "0.0.0.0"),
    (Hop::Garbage, "nonsense"),
];

/// The rule of ADR-0013 section 4: the nearest hop that is no listed proxy is the client.
fn expected(peer: Option<Hop>, chain: &[Hop]) -> Result<Hop, NetRefusal> {
    let judge = |hop| match hop {
        Hop::Client => Ok(Hop::Client),
        Hop::Stranger => Err(NetRefusal::NotAllowed),
        Hop::Unspecified => Err(NetRefusal::UnknownPeer),
        Hop::Garbage => Err(NetRefusal::BadForwardedFor),
        Hop::Proxy => Err(NetRefusal::ProxyAsClient),
    };
    match peer {
        None | Some(Hop::Unspecified) => Err(NetRefusal::UnknownPeer),
        Some(Hop::Proxy) => {
            let nearest = chain.iter().rev().find(|hop| **hop != Hop::Proxy);
            judge(*nearest.unwrap_or(&Hop::Proxy))
        }
        Some(_) if !chain.is_empty() => Err(NetRefusal::ForwardedFromUnlisted),
        Some(hop) => judge(hop),
    }
}

/// Every chain of up to four hops, from every kind of peer, in one header line and in one line for
/// each hop.
#[test]
fn every_short_chain_names_the_nearest_hop_that_is_no_proxy() {
    let rules = rules("203.0.113.0/24", "10.0.0.5");
    let peers = HOPS
        .iter()
        .filter(|(hop, _)| *hop != Hop::Garbage)
        .map(|(hop, text)| {
            (
                Some(*hop),
                Some(text.parse::<IpAddr>().expect("an address")),
            )
        })
        .chain([(None, None)]);
    let peers: Vec<_> = peers.collect();
    for length in 0..=4u32 {
        for number in 0..5usize.pow(length) {
            let picked: Vec<_> = (0..length)
                .map(|at| HOPS[number / 5usize.pow(at) % 5])
                .collect();
            let chain: Vec<Hop> = picked.iter().map(|(hop, _)| *hop).collect();
            let lines: Vec<&str> = picked.iter().map(|(_, text)| *text).collect();
            let joined = lines.join(", ");
            let joined = [joined.as_str()];
            // No hop is no header at all.
            let one = &joined[..lines.len().min(1)];
            for (peer, address) in &peers {
                for lines in [one, lines.as_slice()] {
                    let headers = lines
                        .iter()
                        .map(|line| ("X-Forwarded-For", line.as_bytes()));
                    let client = rules.admits(*address, headers);
                    let expected = expected(*peer, &chain)
                        .map(|_| "203.0.113.9".parse::<IpAddr>().expect("an address"));
                    assert_eq!(client, expected, "{address:?} {lines:?}");
                }
            }
        }
    }
}

/// `name` in every mix of upper and lower case.
fn casings(name: &str) -> Vec<String> {
    let letters = name.bytes().filter(u8::is_ascii_alphabetic).count();
    let one = |mask: usize| -> String {
        let mut letter = 0;
        let mix = |c: char| {
            if !c.is_ascii_alphabetic() {
                return c;
            }
            letter += 1;
            if mask & (1 << (letter - 1)) == 0 {
                c
            } else {
                c.to_ascii_uppercase()
            }
        };
        name.chars().map(mix).collect()
    };
    (0..1 << letters).map(one).collect()
}

#[test]
fn a_forwarded_header_is_known_in_every_letter_case() {
    let names = [
        "forwarded",
        "x-real-ip",
        "x-forwarded-for",
        "x-forwarded-host",
    ];
    for name in names {
        for written in casings(name) {
            assert!(is_forwarded_header(&written), "{written}");
        }
    }
    for name in ["", "x-forwarded", "forwarded-for", "x-real-ips", "host"] {
        assert!(!is_forwarded_header(name), "{name:?}");
    }
}
