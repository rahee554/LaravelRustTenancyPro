//! The two decisions, for every combination of marker, default connection and wanted tenant.

use super::super::state::{inside, may_enter};
use super::*;

/// Every kind of marker there is: none, not a tenant id, and each of two tenants.
const MARKERS: [Option<&str>; 5] = [None, Some(""), Some("../A"), Some("a"), Some("b")];

/// Every kind of default connection: central, the fail-closed one, each tenant's, each seeder's.
const CONNECTIONS: [&str; 6] = [
    "central",
    crate::database::fail_closed::NO_TENANT_CONNECTION,
    "tenant:a",
    "tenant:b",
    "seed:tenant:a",
    "seed:tenant:b",
];

#[test]
fn code_is_in_a_tenant_only_when_marker_and_connection_name_the_same_one() {
    for marker in MARKERS {
        for connection in CONNECTIONS {
            let found = inside(marker, connection);
            let expected = match (marker, connection) {
                (Some("a"), "tenant:a") => Ok(id("a")),
                (Some("b"), "tenant:b") => Ok(id("b")),
                (None, _) => Err(NoTenant::Missing),
                (Some("a" | "b"), _) => Err(NoTenant::ScopeMismatch),
                (Some(_), _) => Err(NoTenant::Invalid),
            };
            assert_eq!(found, expected, "{marker:?} on {connection}");
        }
    }
}

#[test]
fn a_tenant_is_entered_only_from_no_tenant_or_from_itself() {
    for (wanted, other) in [("a", "b"), ("b", "a")] {
        for marker in MARKERS {
            for connection in CONNECTIONS {
                let names_other =
                    marker == Some(other) || connection.ends_with(&format!("tenant:{other}"));
                let bad_marker = matches!(marker, Some("" | "../A"));
                let entered = may_enter(&id(wanted), marker, connection);
                assert_eq!(
                    entered.is_ok(),
                    !names_other && !bad_marker,
                    "{wanted} from {marker:?} on {connection}: {entered:?}"
                );
            }
        }
    }
}

#[test]
fn outside_the_application_there_is_no_tenant_and_no_panic() {
    assert_eq!(current_tenant(), Err(NoTenant::OutsideApplication));
    assert_eq!(marked_tenant(), Err(NoTenant::OutsideApplication));
    assert_eq!(hold().err(), Some(NoTenant::OutsideApplication));
}
