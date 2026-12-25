//! Broadcast channel authorization. A subscriber gets only channels named for its own tenant, and
//! anything else (public, presence of another tenant, malformed names) is refused.

use laravel_rust_tenancy_pro::broadcasting::{
    BroadcastError, authorize_channel, parse_channel, tenant_channel,
};

use super::support::{ACME, GLOBEX, active_context, scope_of};

#[test]
fn subscriber_is_authorized_for_its_own_tenant_channel_only() {
    let acme = scope_of(&active_context(ACME));
    let own = tenant_channel(&acme, "orders").expect("name");
    assert_eq!(
        own, "tenant.acme.orders",
        "positive: channel is named for acme"
    );
    assert_eq!(
        authorize_channel(&own, &acme),
        Ok(()),
        "positive: acme may subscribe"
    );

    let globex_channel = format!("tenant.{GLOBEX}.orders");
    assert_eq!(
        authorize_channel(&globex_channel, &acme),
        Err(BroadcastError::CrossTenant),
        "leak: acme subscribed to globex's channel"
    );
}

#[test]
fn spoofed_channel_spellings_are_refused_for_another_tenant() {
    let acme = scope_of(&active_context(ACME));
    for spoofed in [
        "tenant.globex.orders",
        "tenant.GLOBEX.orders",
        "tenant.Acme.orders",
        "presence-tenant.globex.orders",
        "private-tenant.globex.orders",
    ] {
        assert!(
            authorize_channel(spoofed, &acme).is_err(),
            "leak: acme authorized for {spoofed}"
        );
    }
}

#[test]
fn channels_that_are_not_tenant_channels_are_refused() {
    assert!(
        authorize_channel("tenant.acme.orders", &scope_of(&active_context(ACME))).is_ok(),
        "positive control"
    );
    let acme = scope_of(&active_context(ACME));
    for not_tenant in [
        "orders",
        "tenant.acme",
        "tenant..orders",
        "tenant.acme.orders/../tenant.globex.orders",
        "tenant.acme.orders?x=tenant.globex",
        "",
    ] {
        assert!(
            authorize_channel(not_tenant, &acme).is_err(),
            "channel {not_tenant:?} must not authorize"
        );
    }
}

#[test]
fn a_tenant_cannot_name_a_channel_for_another_tenant() {
    assert!(
        tenant_channel(&scope_of(&active_context(ACME)), "orders").is_ok(),
        "positive control"
    );
    let acme = scope_of(&active_context(ACME));
    // The rest segment cannot carry a different tenant's prefix, a path or a control byte.
    for rest in ["../tenant.globex.orders", "x/../y", "a\nb", "a b", ""] {
        assert_eq!(
            tenant_channel(&acme, rest),
            Err(BroadcastError::InvalidName),
            "rest {rest:?} must be refused"
        );
    }
    let too_long = "x".repeat(120);
    assert_eq!(
        tenant_channel(&acme, &too_long),
        Err(BroadcastError::InvalidName)
    );
}

#[test]
fn parsed_channel_carries_the_owner_tenant_id() {
    let (id, rest) = parse_channel("tenant.globex.orders.42").expect("parses");
    assert_eq!(id, GLOBEX);
    assert_eq!(rest, "orders.42");
    assert_eq!(
        parse_channel("tenant.globex"),
        Err(BroadcastError::NotTenantChannel),
        "a channel with no rest has no owner to check"
    );
}
