use super::*;

fn id(s: &str) -> TenantId {
    TenantId::new(s).unwrap()
}

#[test]
fn names_are_prefixed_with_the_tenant() {
    let t = id("acme");
    assert_eq!(
        tenant_channel(Some(&t), "orders.1").unwrap(),
        "tenant.acme.orders.1"
    );
}

#[test]
fn missing_tenant_fails_closed() {
    assert_eq!(
        tenant_channel(None, "orders"),
        Err(BroadcastError::NoTenant)
    );
    assert_eq!(authorize("acme", None), Err(BroadcastError::NoTenant));
    assert_eq!(
        authorize_channel("tenant.acme.x", None),
        Err(BroadcastError::NoTenant)
    );
}

#[test]
fn name_length_limit_is_119_bytes_and_fits_the_framework_cap() {
    let t = id(&"a".repeat(64));
    let ok = "x".repeat(119);
    let name = tenant_channel(Some(&t), &ok).unwrap();
    assert!("presence-".len() + name.len() <= 200);
    assert_eq!(
        tenant_channel(Some(&t), &"x".repeat(120)),
        Err(BroadcastError::InvalidName)
    );
}

#[test]
fn bad_rest_is_refused() {
    let t = id("acme");
    for bad in ["", "a b", "a/b", "a:b", "é"] {
        assert_eq!(
            tenant_channel(Some(&t), bad),
            Err(BroadcastError::InvalidName),
            "{bad:?}"
        );
    }
}

#[test]
fn same_tenant_subscription_is_allowed() {
    let t = id("acme");
    assert_eq!(authorize_channel("tenant.acme.orders", Some(&t)), Ok(()));
}

#[test]
fn cross_tenant_subscription_is_refused() {
    let t = id("acme");
    assert_eq!(
        authorize_channel("tenant.globex.orders", Some(&t)),
        Err(BroadcastError::CrossTenant)
    );
    // A prefix of the id is not a match.
    assert_eq!(authorize("acm", Some(&t)), Err(BroadcastError::CrossTenant));
}

#[test]
fn non_tenant_channels_are_refused() {
    let t = id("acme");
    for c in [
        "orders",
        "tenant.",
        "tenant.acme",
        "tenant..x",
        "tenantacme.x.y",
    ] {
        assert_eq!(
            authorize_channel(c, Some(&t)),
            Err(BroadcastError::NotTenantChannel),
            "{c}"
        );
    }
}

#[test]
fn built_names_round_trip() {
    let t = id("acme");
    let name = tenant_channel(Some(&t), "a.b").unwrap();
    assert_eq!(parse_channel(&name), Ok(("acme", "a.b")));
}
