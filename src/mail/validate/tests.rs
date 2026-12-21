use super::endpoint_ok;
use crate::domain::Domain;

fn refused(hosts: &[&str]) {
    for host in hosts {
        let url = format!("https://{host}/v1");
        assert!(!endpoint_ok(&url), "{url} must be refused");
    }
}

fn accepted(hosts: &[&str]) {
    for host in hosts {
        let url = format!("https://{host}/v1");
        assert!(endpoint_ok(&url), "{url} must be accepted");
    }
}

#[test]
fn non_canonical_ipv4_forms_are_refused() {
    refused(&[
        // Short forms.
        "127.1",
        "127.0.1",
        "8.8.2056",
        // Octal and leading zeros.
        "0177.0.0.1",
        "0177.1",
        "127.000.000.001",
        "08.8.8.8",
        "8.8.8.08",
        "017700000001",
        // Hex.
        "0x7f.1",
        "0x7f.0.0.1",
        "0x7f.0x0.0x0.0x1",
        "8.8.8.0x8",
        "0x7f000001",
        "0X7F000001",
        // One decimal number.
        "2130706433",
        "134744072",
        // Not an address at all, but only digits and dots.
        "8.8.8.8.8",
        "256.1.1.1",
        "8.8.8.8.",
        "...",
        "1..1.1",
    ]);
}

#[test]
fn canonical_public_ipv4_is_accepted() {
    accepted(&[
        "8.8.8.8",
        "1.1.1.1:443",
        "100.63.255.255",
        "100.128.0.1",
        "172.32.0.1",
    ]);
}

#[test]
fn cgnat_and_other_special_ipv4_are_refused() {
    refused(&[
        "100.64.0.1",
        "100.100.100.200",
        "100.127.255.254",
        "0.0.0.0",
        "0.1.2.3",
        "127.0.0.1",
        "127.255.255.254:8443",
        "10.0.0.5",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.1.1",
        "169.254.169.254",
        "192.0.0.8",
        "192.0.2.1",
        "198.18.0.1",
        "198.19.255.255",
        "198.51.100.7",
        "203.0.113.9",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
    ]);
}

#[test]
fn special_ipv6_is_refused_and_public_ipv6_accepted() {
    refused(&[
        "[::1]",
        "[::1]:443",
        "[::]",
        "[::ffff:127.0.0.1]",
        "[::ffff:8.8.8.8]",
        "[::127.0.0.1]",
        "[64:ff9b::a00:1]",
        "[64:ff9b:1::a00:1]",
        "[2002:a00:1::1]",
        "[2001::1]",
        "[2001:db8::1]",
        "[fd00::1]",
        "[fc00::1]",
        "[fe80::1]",
        "[fec0::1]",
        "[ff02::1]",
        // Bare IPv6 is not a URL authority; malformed brackets and tails.
        "::1",
        "2606:4700:4700::1111",
        "[2606:4700:4700::1111",
        "[2606:4700:4700::1111]x",
        "[2606:4700:4700::1111]:",
        "[fe80::1%25eth0]",
        "[api.resend.com]",
    ]);
    accepted(&["[2606:4700:4700::1111]", "[2606:4700:4700::1111]:8443"]);
}

#[test]
fn private_and_malformed_names_are_refused() {
    refused(&[
        "localhost",
        "LOCALHOST:8443",
        "localhost.",
        "app.localhost",
        "metadata",
        "intranet:443",
        "metadata.google.internal",
        "printer.local",
        "printer.local.",
        "box.localdomain",
        "router.lan",
        "nas.home.arpa",
        "home.arpa",
        "a_b.test",
        "-h.test",
        "a..test",
        "api.resend.com:0",
        "api.resend.com:65536",
        "api.resend.com:x",
        ":443",
        "",
        "a.test,b.test",
        "a.test%2f",
    ]);
}

#[test]
fn public_names_are_accepted() {
    accepted(&[
        "api.resend.com",
        "API.Resend.COM:443",
        "api.resend.com.",
        "mail.a.test:8443",
        "1e100.net",
        "a.notinternal",
        "notlocal.test",
        "lan.example.com",
        "b\u{fc}cher.example",
    ]);
}

#[test]
fn names_follow_the_tenant_domain_parser() {
    // The mail filter never accepts a name that the tenant-domain normalizer refuses.
    for host in [
        "a_b.test", "*.a.test", "a.test:0", "127.1", "0x7f.1", "x.0x10", "a-.test",
    ] {
        assert!(Domain::parse(host).is_err(), "{host}");
        assert!(!endpoint_ok(&format!("https://{host}")), "{host}");
    }
}
