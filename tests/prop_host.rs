//! Property tests for host normalisation (PKG-QUALITY-001).
//!
//! A `Domain` is the only form a host takes after resolution, so these check the invariants every
//! accepted host must hold, whatever the input.

use laravel_rust_tenancy_pro::Domain;
use proptest::prelude::*;

/// One ASCII label in either case: alphanumeric runs joined by at most one single hyphen. Labels
/// never start or end with `-` and never hold `--`, so the parser must accept them.
fn ascii_label() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9]{1,8}(-[a-zA-Z0-9]{1,8})?"
}

/// A label that is non-ASCII and so goes through IDNA (converted to punycode).
fn idn_label() -> impl Strategy<Value = String> {
    prop::sample::select(vec!["bücher", "münchen", "例え", "пример", "Ünïcode"])
        .prop_map(String::from)
}

/// Raw hosts the parser must accept, with the lowercase form for ASCII-only hosts (`None` for IDN).
///
/// The last label starts with a letter, so the host never "ends in a number" (an IPv4 address,
/// which `Domain::parse` refuses). The port is `1..=65535` and the trailing dot is optional.
fn valid_host() -> impl Strategy<Value = (String, Option<String>)> {
    let tld = "[a-zA-Z][a-zA-Z0-9]{1,9}";
    let ascii = (prop::collection::vec(ascii_label(), 1..4), tld).prop_map(|(labels, tld)| {
        let host = format!("{}.{tld}", labels.join("."));
        let expected = host.to_ascii_lowercase();
        (host, Some(expected))
    });
    let idn = (prop::collection::vec(ascii_label(), 0..3), idn_label(), tld).prop_map(
        |(mut labels, idn, tld)| {
            labels.push(idn);
            labels.push(tld);
            (labels.join("."), None)
        },
    );
    let host = prop_oneof![3 => ascii, 1 => idn];
    (host, prop::option::of(1u16..=65535), any::<bool>()).prop_map(
        |((host, expected), port, dot)| {
            let mut raw = host;
            if dot {
                raw.push('.');
            }
            if let Some(port) = port {
                raw.push_str(&format!(":{port}"));
            }
            (raw, expected)
        },
    )
}

proptest! {
    /// Valid hosts are accepted and reach the canonical form: lowercase, no port, no trailing dot.
    #[test]
    fn valid_hosts_normalise_to_canonical_form((raw, expected) in valid_host()) {
        let domain = Domain::parse(&raw).expect("a generated valid host is accepted");
        let host = domain.as_str();
        prop_assert!(host.is_ascii());
        prop_assert_eq!(host.to_ascii_lowercase(), host);
        prop_assert!(!host.contains(':'));
        prop_assert!(!host.ends_with('.'));
        if let Some(expected) = expected {
            prop_assert_eq!(host, expected.as_str());
        }
    }

    /// Normalising an accepted valid host again changes nothing, and case does not matter.
    #[test]
    fn valid_hosts_are_idempotent((raw, _) in valid_host()) {
        let first = Domain::parse(&raw).expect("a generated valid host is accepted");
        let second = Domain::parse(first.as_str()).expect("an accepted host re-parses");
        prop_assert_eq!(&first, &second);
        prop_assert_eq!(Domain::parse(&raw.to_uppercase()).ok(), Some(first));
    }
}

proptest! {
    /// Any input is either rejected or normalised; it never panics.
    #[test]
    fn parsing_never_panics(input in ".{0,300}") {
        let _ = Domain::parse(&input);
    }

    /// Every accepted host is lowercase ASCII, has no port and no trailing dot.
    #[test]
    fn accepted_hosts_are_canonical(input in ".{0,300}") {
        if let Ok(domain) = Domain::parse(&input) {
            let host = domain.as_str();
            prop_assert!(host.is_ascii());
            prop_assert_eq!(host.to_ascii_lowercase(), host);
            prop_assert!(!host.contains(':'));
            prop_assert!(!host.ends_with('.'));
        }
    }

    /// Normalising an accepted host again changes nothing (idempotence).
    #[test]
    fn normalisation_is_idempotent(input in ".{0,300}") {
        if let Ok(first) = Domain::parse(&input) {
            let second = Domain::parse(first.as_str()).expect("an accepted host re-parses");
            prop_assert_eq!(first, second);
        }
    }

    /// Case never changes which host a request names.
    #[test]
    fn case_does_not_change_the_host(input in "[a-zA-Z0-9.-]{1,60}") {
        prop_assert_eq!(
            Domain::parse(&input).ok(),
            Domain::parse(&input.to_ascii_uppercase()).ok()
        );
    }
}

proptest! {
    /// Host-shaped input must be accepted, so the accept-path properties above really run.
    #[test]
    fn host_shaped_input_is_accepted(
        labels in prop::collection::vec("[a-z0-9]{1,10}", 1..3),
        tld in "[a-z][a-z]{1,9}",
    ) {
        // The last label holds a letter, so the input is never a bare IPv4 address.
        let host = format!("{}.{tld}", labels.join("."));
        let domain = Domain::parse(&host).expect("a plain hostname is accepted");
        prop_assert_eq!(domain.as_str(), host.as_str());
    }

    /// Userinfo, paths and wildcards are refused, whatever surrounds them.
    #[test]
    fn hosts_with_separators_that_cannot_be_hostnames_are_refused(
        name in "[a-z]{1,10}",
        sep in prop::sample::select(vec!["/", "@", "*", " "]),
    ) {
        let input = format!("{name}{sep}example.com");
        prop_assert!(Domain::parse(&input).is_err());
    }
}
