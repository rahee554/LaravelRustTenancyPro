//! A full pool budget is answered with a 503 response, not an error the framework logs at error
//! level for every request. The body is fixed text; a configuration failure stays an error.

use super::*;
use crate::middleware::routing::RoutingError;
use crate::pool::PoolError;

fn exhausted() -> RoutingError {
    RoutingError::Pool(PoolError::Exhausted { open_pools: 4242 })
}

#[test]
fn pool_exhaustion_is_a_503_response_with_a_fixed_body() {
    for wants_json in [true, false] {
        let response = refuse(&exhausted(), wants_json).expect("a response, not an error");
        let http = response.into_http();
        assert_eq!(http.status(), 503);
        let content_type = http.headers()["content-type"].to_str().unwrap().to_owned();
        assert_eq!(content_type.contains("json"), wants_json);
    }
    let changed = refuse(&RoutingError::Pool(PoolError::SettingsChanged), false).unwrap();
    assert_eq!(changed.into_http().status(), 503);
}

#[test]
fn the_busy_message_holds_no_tenant_data() {
    assert!(!BUSY_MESSAGE.chars().any(|c| c.is_ascii_digit()));
    assert!(!BUSY_MESSAGE.contains("tenant:"));
}

#[test]
fn configuration_failures_stay_errors_and_unknown_tenants_stay_404() {
    assert!(refuse(&RoutingError::InvalidSettings, true).is_err());
    assert!(refuse(&RoutingError::Pool(PoolError::EngineMismatch), true).is_err());
    let missing = refuse(&RoutingError::MissingTenant, true).unwrap();
    assert_eq!(missing.into_http().status(), 404);
}
