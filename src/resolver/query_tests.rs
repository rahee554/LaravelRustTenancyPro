//! Unit tests for the query resolver's value checks (split out to keep files under 300 lines).

use super::*;

const PROXY: &str = "10.0.0.1";

fn resolver() -> QueryResolver {
    QueryResolver::new(&[PROXY.parse().expect("valid address")])
}

fn from_proxy(query: &str) -> RequestParts {
    RequestParts {
        host: Some("app.example.test".to_owned()),
        path: "/".to_owned(),
        headers: Vec::new(),
        peer: Some(PROXY.parse().expect("valid address")),
        query: Some(query.to_owned()),
    }
}

#[test]
fn an_invalid_value_is_bad_query_not_an_unknown_tenant() {
    for query in [
        "tenant=%00",
        "tenant=../etc",
        "tenant=a%2Fb",
        "tenant=Acme",
        "tenant=a b",
    ] {
        assert!(
            matches!(
                resolver().resolve(&from_proxy(query)),
                Err(ResolveError::BadQuery(_))
            ),
            "{query} was not refused as a bad value"
        );
    }
}

#[test]
fn an_empty_value_names_no_tenant() {
    assert_eq!(resolver().resolve(&from_proxy("tenant=")), Ok(None));
}

#[test]
fn a_repeated_identical_value_resolves_once() {
    assert_eq!(
        resolver().resolve(&from_proxy("tenant=acme&tenant=acme")),
        Ok(Some(TenantKey::Id(TenantId::new("acme").unwrap())))
    );
}

#[test]
fn the_parameter_name_is_matched_exactly() {
    for query in ["Tenant=acme", "tenant%3Dacme", "tenants=acme"] {
        assert_eq!(resolver().resolve(&from_proxy(query)), Ok(None), "{query}");
    }
}
