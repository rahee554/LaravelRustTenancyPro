use std::net::{Ipv4Addr, Ipv6Addr};

use super::*;

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const REMOTE: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));

fn good() -> RequestFacts<'static> {
    RequestFacts {
        peer: LOOPBACK,
        sec_fetch_site: None,
        forwarded: false,
        passed: true,
        in_tenant: true,
    }
}

/// Every way a caller is not a page or program of this machine.
fn not_local() -> [RequestFacts<'static>; 6] {
    [
        RequestFacts {
            peer: REMOTE,
            ..good()
        },
        RequestFacts {
            peer: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            ..good()
        },
        RequestFacts {
            sec_fetch_site: Some("cross-site"),
            ..good()
        },
        RequestFacts {
            sec_fetch_site: Some("same-site"),
            ..good()
        },
        RequestFacts {
            sec_fetch_site: Some(""),
            ..good()
        },
        RequestFacts {
            forwarded: true,
            ..good()
        },
    ]
}

#[test]
fn a_same_origin_loopback_request_is_local() {
    assert!(good().is_local() && good().may_probe());
    for site in ["none", "same-origin", "Same-Origin"] {
        let facts = RequestFacts {
            sec_fetch_site: Some(site),
            ..good()
        };
        assert!(facts.is_local() && facts.may_probe(), "{site}");
    }
    let v6 = RequestFacts {
        peer: IpAddr::V6(Ipv6Addr::LOCALHOST),
        ..good()
    };
    assert!(v6.is_local());
    // The page itself is no tenant's and carries no pass.
    let page = RequestFacts {
        passed: false,
        in_tenant: false,
        ..good()
    };
    assert!(page.is_local());
}

#[test]
fn every_failed_condition_refuses() {
    for facts in not_local() {
        assert!(!facts.is_local(), "{facts:?}");
        assert!(!facts.may_enter(), "{facts:?}");
        assert!(!facts.may_probe(), "{facts:?}");
    }
}

#[test]
fn a_probe_needs_the_pass_and_a_resolved_tenant() {
    let bare = RequestFacts {
        passed: false,
        ..good()
    };
    assert!(!bare.may_enter() && !bare.may_probe());
    let nowhere = RequestFacts {
        in_tenant: false,
        ..good()
    };
    assert!(nowhere.may_enter() && !nowhere.may_probe());
}

#[test]
fn the_guard_does_not_print_its_pass() {
    let guard = ProbeGuard::new(Secret::new("a-made-up-pass"));
    assert!(!format!("{guard:?}").contains("a-made-up-pass"));
}
