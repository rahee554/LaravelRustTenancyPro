//! The order of a rollout, for every small set of tenants and every small plan.

use super::*;
use crate::tenant::TenantId;

const IDS: [&str; 5] = ["a", "b", "c", "d", "e"];

/// The tenants of `IDS` with an active one where the bit is set.
fn tenants(active: u32) -> Vec<(String, String)> {
    let status = |i: usize| match (active >> i) & 1 {
        1 => "active",
        _ => "suspended",
    };
    let ids = IDS.iter().enumerate();
    ids.map(|(i, id)| ((*id).to_owned(), status(i).to_owned()))
        .collect()
}

#[test]
fn every_plan_names_each_tenant_once_with_active_canaries_first_and_full_batches() {
    for active in 0..32_u32 {
        let tenants = tenants(active);
        for count in 0..=6 {
            for batch_size in 0..=6 {
                let plan = RolloutPlan {
                    canary: Canary::First(count),
                    batch_size,
                    batch_pause: 0,
                };
                let order = arrange(&tenants, &plan);
                if active == 0 {
                    assert_eq!(order, Err(RolloutError::NoTenants));
                    continue;
                }
                let order = order.unwrap();
                let mut ids: Vec<&str> = order.iter().map(|(id, _)| *id).collect();
                ids.sort_unstable();
                assert_eq!(ids, IDS, "each tenant once");
                let canary = order.iter().filter(|(_, batch)| *batch == 0);
                assert_eq!(
                    canary.clone().count() as u32,
                    count.min(active.count_ones())
                );
                for (id, _) in canary {
                    assert!(tenants.iter().any(|t| t.0 == *id && t.1 == "active"));
                }
                // The batches follow each other, and only the last one may be smaller.
                let size = batch_size.max(1) as usize;
                let rest: Vec<i64> = order.iter().map(|o| o.1).filter(|b| *b > 0).collect();
                for (place, batch) in rest.iter().enumerate() {
                    assert_eq!(*batch, (place / size + 1) as i64, "{active:b} {plan:?}");
                }
            }
        }
    }
}

#[test]
fn a_named_canary_must_be_active_and_counts_once() {
    let named = |ids: &[&str]| RolloutPlan {
        canary: Canary::Tenants(ids.iter().map(|id| TenantId::new(*id).unwrap()).collect()),
        ..RolloutPlan::default()
    };
    let tenants = tenants(0b01111);
    let order = arrange(&tenants, &named(&["c", "a", "c"])).unwrap();
    assert_eq!(order[..3], [("c", 0), ("a", 0), ("b", 1)]);
    for bad in ["e", "nobody"] {
        let refusal = arrange(&tenants, &named(&["a", bad])).unwrap_err();
        assert_eq!(refusal, RolloutError::BadCanary(bad.to_owned()));
    }
}
