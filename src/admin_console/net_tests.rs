//! The network rules of ADR-0013 section 4.

use super::*;

fn ip(text: &str) -> IpAddr {
    text.parse().expect("an address")
}

fn rules() -> NetworkRules {
    NetworkRules {
        allow: parse_list("A", "203.0.113.0/24, 2001:db8::/32").expect("valid"),
        proxies: parse_list("P", "10.0.0.5").expect("valid"),
    }
}

fn admit(rules: &NetworkRules, peer: &str, lines: &[&str]) -> Result<IpAddr, NetRefusal> {
    let headers = lines
        .iter()
        .map(|line| ("x-forwarded-for", line.as_bytes()));
    rules.admits(Some(ip(peer)), headers)
}

#[test]
fn allowed_clients_pass_directly_and_through_a_listed_proxy() {
    let client = ip("203.0.113.9");
    assert_eq!(admit(&rules(), "203.0.113.9", &[]), Ok(client));
    assert_eq!(admit(&rules(), "::ffff:203.0.113.9", &[]), Ok(client));
    assert_eq!(admit(&rules(), "2001:db8::1", &[]), Ok(ip("2001:db8::1")));
    for lines in [
        &["203.0.113.9"][..],
        &["203.0.113.9:4711"],
        &["198.51.100.1, 203.0.113.9"],
        &["203.0.113.9", "10.0.0.5"],
    ] {
        assert_eq!(admit(&rules(), "10.0.0.5", lines), Ok(client), "{lines:?}");
    }
}

#[test]
fn forwarded_headers_from_an_unlisted_peer() {
    // Also from a peer in the allow list: it may not speak for somebody else.
    for peer in ["198.51.100.7", "203.0.113.1"] {
        for name in [
            "x-forwarded-for",
            "X-Real-IP",
            "forwarded",
            "x-forwarded-host",
        ] {
            let headers = [(name, &b"203.0.113.9"[..])];
            assert_eq!(
                rules().admits(Some(ip(peer)), headers),
                Err(NetRefusal::ForwardedFromUnlisted),
                "{peer} {name}"
            );
        }
    }
}

#[test]
fn a_forged_entry_is_not_the_client_even_when_the_application_trusts_every_hop() {
    // An application that trusts 10.0.0.0/8 reports the leftmost entry here, which the client
    // wrote. The rule walks from the right instead.
    let rules = NetworkRules {
        allow: parse_list("A", "10.9.0.0/16").expect("valid"),
        proxies: parse_list("P", "10.0.0.5").expect("valid"),
    };
    for lines in [&["10.9.9.9, 10.1.2.3"][..], &["10.9.9.9", "10.1.2.3"]] {
        assert_eq!(
            admit(&rules, "10.0.0.5", lines),
            Err(NetRefusal::NotAllowed),
            "{lines:?}"
        );
    }
}

#[test]
fn two_different_proxies_in_the_chain_are_both_skipped() {
    let rules = NetworkRules {
        allow: parse_list("A", "203.0.113.0/24").expect("valid"),
        proxies: parse_list("P", "10.0.0.5,192.168.7.1").expect("valid"),
    };
    let client = ip("203.0.113.9");
    for lines in [
        &["203.0.113.9, 192.168.7.1"][..],
        &["198.51.100.1, 203.0.113.9", "192.168.7.1"],
    ] {
        assert_eq!(admit(&rules, "10.0.0.5", lines), Ok(client), "{lines:?}");
    }
    assert_eq!(
        admit(
            &rules,
            "10.0.0.5",
            &["203.0.113.9, 198.51.100.1, 192.168.7.1"]
        ),
        Err(NetRefusal::NotAllowed)
    );
}

#[test]
fn a_bad_entry_or_no_client_is_refused() {
    for lines in [
        &["unknown"][..],
        &["203.0.113.9, unknown"],
        &["203.0.113.9,"],
        &[""],
    ] {
        assert_eq!(
            admit(&rules(), "10.0.0.5", lines),
            Err(NetRefusal::BadForwardedFor),
            "{lines:?}"
        );
    }
    let bytes = [("x-forwarded-for", &b"\xff"[..])];
    assert_eq!(
        rules().admits(Some(ip("10.0.0.5")), bytes),
        Err(NetRefusal::BadForwardedFor)
    );
}

#[test]
fn the_proxy_itself_as_client_is_refused() {
    let mut open = rules();
    open.allow = parse_list("A", "0.0.0.0/0").expect("valid");
    for lines in [&[][..], &["10.0.0.5"], &["10.0.0.5, 10.0.0.5"]] {
        assert_eq!(
            admit(&open, "10.0.0.5", lines),
            Err(NetRefusal::ProxyAsClient),
            "{lines:?}"
        );
    }
}

#[test]
fn an_unknown_peer_is_refused() {
    let none: [(&str, &[u8]); 0] = [];
    for peer in [None, Some(ip("0.0.0.0")), Some(ip("::"))] {
        assert_eq!(
            rules().admits(peer, none),
            Err(NetRefusal::UnknownPeer),
            "{peer:?}"
        );
    }
    assert_eq!(
        admit(&rules(), "10.0.0.5", &["0.0.0.0"]),
        Err(NetRefusal::UnknownPeer)
    );
}

#[test]
fn other_addresses_are_refused_and_an_empty_list_admits_nobody() {
    assert_eq!(
        admit(&rules(), "198.51.100.7", &[]),
        Err(NetRefusal::NotAllowed)
    );
    let empty = NetworkRules {
        allow: Vec::new(),
        proxies: Vec::new(),
    };
    assert_eq!(
        admit(&empty, "198.51.100.7", &[]),
        Err(NetRefusal::NotAllowed)
    );
}

#[test]
fn forwarded_header_names_and_list_parsing() {
    for name in [
        "Forwarded",
        "x-forwarded-for",
        "X-Forwarded-Host",
        "x-forwarded-proto",
        "X-Real-IP",
    ] {
        assert!(is_forwarded_header(name), "{name}");
    }
    for name in ["host", "x-forwarded", "x-real-ip-2", "origin"] {
        assert!(!is_forwarded_header(name), "{name}");
    }
    assert_eq!(parse_list("A", " , ").expect("empty"), Vec::new());
    for bad in ["*", "10.0.0.0/33", "example.com", "10.0.0.1:80"] {
        let error = parse_list("TENANCY_PRO_ADMIN_PROXIES", bad).expect_err(bad);
        assert!(error.contains("TENANCY_PRO_ADMIN_PROXIES"), "{error}");
    }
    assert_eq!(loopback_networks().len(), 2);
}
