//! Tests for the tenant status change: parsing, event choice and every refusal.

use super::super::status_name;
use super::*;

const CENTRAL: &str = "central_db";

fn id() -> TenantId {
    TenantId::new("acme").unwrap()
}

fn row(status: TenantStatus, database: Option<&str>, provisioning: bool) -> StoredStatus {
    StoredStatus {
        status,
        database: database.map(str::to_owned),
        provisioning,
    }
}

#[test]
fn parse_accepts_exactly_the_column_spellings() {
    for status in [
        TenantStatus::Active,
        TenantStatus::Inactive,
        TenantStatus::Suspended,
        TenantStatus::Blocked,
    ] {
        assert_eq!(parse_status(status_name(status)).unwrap(), status);
    }
    for bad in ["", "Active", " active", "active ", "enabled", "suspend"] {
        assert!(
            matches!(parse_status(bad), Err(AdminError::Tenant(_))),
            "{bad:?}"
        );
    }
}

#[test]
fn active_activates_and_suspended_or_blocked_suspend() {
    assert_eq!(
        transition_for(TenantStatus::Active),
        Some(Transition::Activated)
    );
    assert_eq!(
        transition_for(TenantStatus::Suspended),
        Some(Transition::Suspended)
    );
    assert_eq!(
        transition_for(TenantStatus::Blocked),
        Some(Transition::Suspended)
    );
    assert_eq!(transition_for(TenantStatus::Inactive), None);
}

#[test]
fn an_unknown_tenant_is_refused() {
    let err = plan_status_change(&id(), None, CENTRAL, TenantStatus::Active).unwrap_err();
    assert!(
        matches!(err, AdminError::Unknown(ref t) if t == "acme"),
        "{err}"
    );
}

#[test]
fn the_central_database_row_is_refused_even_when_unchanged() {
    for name in [CENTRAL, "CENTRAL_DB"] {
        for new in [TenantStatus::Active, TenantStatus::Suspended] {
            let stored = row(TenantStatus::Suspended, Some(name), false);
            let err = plan_status_change(&id(), Some(&stored), CENTRAL, new).unwrap_err();
            assert!(matches!(err, AdminError::DatabaseInUse(_)), "{err}");
        }
    }
}

#[test]
fn the_same_status_is_a_no_op() {
    let stored = row(TenantStatus::Active, Some("tenant_acme"), false);
    let plan = plan_status_change(&id(), Some(&stored), CENTRAL, TenantStatus::Active);
    assert_eq!(plan.unwrap(), StatusPlan::Unchanged);
}

#[test]
fn activating_an_unfinished_create_is_refused_but_suspending_it_is_not() {
    let stored = row(TenantStatus::Inactive, Some("tenant_acme"), true);
    let err = plan_status_change(&id(), Some(&stored), CENTRAL, TenantStatus::Active)
        .unwrap_err()
        .to_string();
    assert!(err.contains("still being provisioned"), "{err}");
    let plan = plan_status_change(&id(), Some(&stored), CENTRAL, TenantStatus::Suspended);
    assert_eq!(
        plan.unwrap(),
        StatusPlan::Change {
            from: TenantStatus::Inactive
        }
    );
}

#[test]
fn a_change_reports_the_previous_status_for_default_and_dedicated_rows() {
    for database in [None, Some("tenant_acme")] {
        let stored = row(TenantStatus::Suspended, database, false);
        let plan = plan_status_change(&id(), Some(&stored), CENTRAL, TenantStatus::Active);
        assert_eq!(
            plan.unwrap(),
            StatusPlan::Change {
                from: TenantStatus::Suspended
            }
        );
    }
}

#[cfg(feature = "laravel")]
#[test]
fn an_invalid_id_is_refused_before_any_connection_is_used() {
    let central = CentralTenants {
        connection: "unregistered",
        database: CENTRAL,
    };
    let err = crate::fake_backend::block_on(set_status(central, "Not Valid", TenantStatus::Active))
        .unwrap_err();
    assert!(matches!(err, AdminError::Tenant(_)), "{err}");
}
