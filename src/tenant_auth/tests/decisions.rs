//! Every combination of the inputs that decide about a token, a running session and a path.

use super::{VERIFIER, token};
use crate::handoff;
use crate::impersonation::{Purpose, RedeemRequest, Refusal, accept};
use crate::pool::tests::tenant;
use crate::tenant::TenantStatus;
use crate::tenant_auth::mark::{Impersonation, Standing, standing};
use crate::tenant_auth::path::{base_of, below, same_tenant_path, tenant_address};
use crate::tenant_auth::service::GUARD;
use crate::tenant_auth::store::Row;

const BOTH: [bool; 2] = [false, true];
const TENANTS: [&str; 2] = ["acme", "globex"];
const PURPOSES: [Purpose; 2] = [Purpose::Impersonation, Purpose::Handoff];
const STATUSES: [TenantStatus; 4] = [
    TenantStatus::Active,
    TenantStatus::Inactive,
    TenantStatus::Suspended,
    TenantStatus::Blocked,
];
/// The second before the end, the end, and after it.
const TIMES: [i64; 3] = [999, 1_000, 1_001];

/// Token tenant x host tenant (or none) x central host x status x time x used x token purpose x
/// route purpose x secret x database: a token is accepted in exactly the one right case.
#[test]
fn a_token_is_accepted_only_when_everything_about_it_is_right() {
    let selector = "S".repeat(24);
    let presented = format!("{selector}.{VERIFIER}");
    let (mut seen, mut accepted) = (0, 0);
    for token_tenant in TENANTS {
        for host_tenant in [None, Some("acme"), Some("globex")] {
            for status in STATUSES {
                for purpose in PURPOSES {
                    for route in PURPOSES {
                        for now in TIMES {
                            for bits in 0..16u8 {
                                let [central, used, secret, same_database] =
                                    [0, 1, 2, 3].map(|bit| bits & (1 << bit) != 0);
                                let mut row = token(&selector, token_tenant, purpose);
                                row.consumed_at = used.then_some(500);
                                let host = host_tenant.map(|id| {
                                    let mut tenant = tenant(id);
                                    tenant.status = status;
                                    tenant
                                });
                                let database = match &host {
                                    Some(host) if same_database => host.database.name.as_str(),
                                    _ => "another_database",
                                };
                                let request = RedeemRequest {
                                    on_central_domain: central,
                                    tenant: host.as_ref(),
                                    tenant_identity: Some(database),
                                    guard: GUARD,
                                    purpose: route,
                                    now,
                                };
                                let result: Result<(), Refusal> = match route {
                                    Purpose::Impersonation => {
                                        accept(&request, &presented, Some(&row), secret).map(drop)
                                    }
                                    Purpose::Handoff => {
                                        handoff::redeem(&request, &presented, Some(&row), secret)
                                    }
                                };
                                let right = !central
                                    && host_tenant == Some(token_tenant)
                                    && status == TenantStatus::Active
                                    && purpose == route
                                    && now < 1_000
                                    && !used
                                    && secret
                                    && same_database;
                                assert_eq!(
                                    result.is_ok(),
                                    right,
                                    "{token_tenant} on {host_tenant:?} {status:?} {purpose:?} at \
                                     {route:?} time {now} bits {bits:04b}: {result:?}"
                                );
                                seen += 1;
                                accepted += usize::from(right);
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(seen, 2 * 3 * 4 * 2 * 2 * 3 * 16);
    assert_eq!(accepted, 4, "each tenant with each purpose, once");
}

/// Record there or not x used x ended x time x every part of the mark right or wrong x host tenant.
#[test]
fn an_impersonated_session_goes_on_only_while_its_central_record_says_so() {
    let shown = Impersonation {
        id: "S".repeat(24),
        tenant: "acme".to_owned(),
        actor: "support:7".to_owned(),
        user_id: "1".to_owned(),
        ends_at: 1_000,
    };
    assert_eq!(
        standing(None, &shown, &tenant("acme"), 1),
        Standing::Over,
        "no record"
    );
    for host in TENANTS {
        for purpose in PURPOSES {
            for used in BOTH {
                for ended in BOTH {
                    for now in TIMES {
                        for wrong in 0..7 {
                            let mut row = Row {
                                token: token(&shown.id, "acme", purpose),
                                session_ends_at: used.then_some(1_000),
                                ended_at: ended.then_some(700),
                            };
                            row.token.consumed_at = used.then_some(500);
                            let mut mark = shown.clone();
                            match wrong {
                                0 => {}
                                1 => mark.id = "T".repeat(24),
                                2 => mark.tenant = "globex".to_owned(),
                                3 => mark.actor = "support:8".to_owned(),
                                4 => mark.user_id = "2".to_owned(),
                                5 => mark.ends_at = 5_000,
                                _ => row.token.tenant_identity = Some("replaced".to_owned()),
                            }
                            let own = host == "acme"
                                && purpose == Purpose::Impersonation
                                && used
                                && !ended
                                && wrong == 0;
                            let expected = match (own, now < 1_000) {
                                (false, _) => Standing::Over,
                                (true, false) => Standing::Expired,
                                (true, true) => Standing::Live,
                            };
                            assert_eq!(
                                standing(Some(&row), &mark, &tenant(host), now),
                                expected,
                                "{host} {purpose:?} used {used} ended {ended} {now} wrong {wrong}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a_redirect_stays_on_the_tenant() {
    for path in [
        "/",
        "/dashboard",
        "/a/b?next=/../x#../y",
        "/a..b",
        "/.well-known/x",
    ] {
        assert!(same_tenant_path(path), "{path}");
    }
    for path in [
        "",
        "dashboard",
        "//evil.example",
        "https://evil.example",
        "/\\evil.example",
        "/../globex",
        "/a/../../globex",
        "/a/..",
        "/./a",
        "/%2e%2e/globex",
        "/.%2E/globex",
        "/a%2f..%2fb",
        "/a\r\nLocation: x",
    ] {
        assert!(!same_tenant_path(path), "{path:?}");
        assert_eq!(below("/acme", path), None, "{path:?}");
    }
    assert_eq!(below("", "/").as_deref(), Some("/"));
    assert_eq!(below("/acme", "/").as_deref(), Some("/acme"));
    assert_eq!(below("/acme", "/a?b=c").as_deref(), Some("/acme/a?b=c"));
    assert_eq!(below("//evil.example", "/a"), None);
    assert_eq!(base_of("/tenancy/leave"), "");
    assert_eq!(base_of("/acme/tenancy/leave"), "/acme");
    assert_eq!(base_of("/tenancy/tenancy/leave"), "/tenancy");
}

#[test]
fn a_tenant_address_is_a_host_with_an_optional_path() {
    for (given, kept) in [
        ("https://acme.example.com", "https://acme.example.com"),
        ("https://acme.example.com/", "https://acme.example.com"),
        ("http://acme.localhost:8000", "http://acme.localhost:8000"),
        ("https://example.com/acme", "https://example.com/acme"),
    ] {
        assert_eq!(tenant_address(given).unwrap(), kept);
    }
    for given in [
        "",
        "acme.example.com",
        "ftp://acme.example.com",
        "javascript:alert(1)",
        "https://user@evil.example",
        "https://example.com/acme?x=1",
        "https://example.com/acme#x",
        "https://example.com/../x",
        "https:///acme",
    ] {
        assert!(tenant_address(given).is_err(), "{given:?}");
    }
}
