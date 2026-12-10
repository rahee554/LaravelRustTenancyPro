//! Property tests for host normalisation (PKG-QUALITY-001).
//!
//! A `Domain` is the only form a host takes after resolution, so these check the invariants every
//! accepted host must hold, whatever the input.

use af_multitenancy::Domain;
use proptest::prelude::*;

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
