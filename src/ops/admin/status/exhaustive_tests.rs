//! Every status change there is: each stored row, or none, against each new status.

use super::*;

const CENTRAL: &str = "central_db";
const STATUSES: [TenantStatus; 4] = [
    TenantStatus::Active,
    TenantStatus::Inactive,
    TenantStatus::Suspended,
    TenantStatus::Blocked,
];

#[test]
fn every_status_change_is_planned_or_refused_by_the_rules() {
    let id = TenantId::new("acme").unwrap();
    for new in STATUSES {
        assert!(matches!(
            plan_status_change(&id, None, CENTRAL, new),
            Err(AdminError::Unknown(_))
        ));
        assert_eq!(new.is_servable(), new == TenantStatus::Active);
        for from in STATUSES {
            for database in [None, Some("tenant_acme"), Some(CENTRAL), Some("Central_DB")] {
                for provisioning in [false, true] {
                    let stored = StoredStatus {
                        status: from,
                        database: database.map(str::to_owned),
                        provisioning,
                    };
                    let plan = plan_status_change(&id, Some(&stored), CENTRAL, new);
                    let central = !matches!(database, None | Some("tenant_acme"));
                    let unfinished = provisioning && new == TenantStatus::Active;
                    match plan {
                        Err(AdminError::DatabaseInUse(_)) => assert!(central, "{stored:?} {new:?}"),
                        Err(AdminError::Backend(_)) => {
                            assert!(!central && unfinished && from != new, "{stored:?} {new:?}");
                        }
                        Ok(StatusPlan::Unchanged) => {
                            assert!(!central && from == new, "{stored:?} {new:?}");
                        }
                        Ok(StatusPlan::Change { from: before }) => {
                            assert!(!central && !unfinished && from != new, "{stored:?} {new:?}");
                            assert_eq!(before, from);
                        }
                        Err(other) => panic!("{stored:?} {new:?}: {other}"),
                    }
                }
            }
        }
    }
}

/// Each name in every mix of upper and lower case, and with one byte more in front or behind.
#[test]
fn a_status_is_read_only_as_the_column_spells_it() {
    for name in ["active", "inactive", "suspended", "blocked"] {
        for mask in 0..1usize << name.len() {
            let written: String = name
                .char_indices()
                .map(|(at, c)| {
                    if mask & (1 << at) == 0 {
                        c
                    } else {
                        c.to_ascii_uppercase()
                    }
                })
                .collect();
            assert_eq!(parse_status(&written).is_ok(), mask == 0, "{written}");
        }
        for byte in 0..=127u8 {
            let c = char::from(byte);
            assert!(parse_status(&format!("{name}{c}")).is_err(), "{name}{c:?}");
            // `inactive` is `active` with two more letters, never with one.
            assert!(parse_status(&format!("{c}{name}")).is_err(), "{c:?}{name}");
        }
    }
}
