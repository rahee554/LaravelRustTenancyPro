//! Every state with every event, and every small tally: the whole input space, not samples.

use super::*;

const EVENTS: [RolloutEvent; 7] = [
    RolloutEvent::Pause,
    RolloutEvent::Resume,
    RolloutEvent::Cancel,
    RolloutEvent::Retry,
    RolloutEvent::CanaryFailed,
    RolloutEvent::AllDone,
    RolloutEvent::Idle,
];

const TENANT_EVENTS: [TenantEvent; 7] = [
    TenantEvent::Claim,
    TenantEvent::Migrated,
    TenantEvent::Failed,
    TenantEvent::NotActive,
    TenantEvent::Deleted,
    TenantEvent::Lost,
    TenantEvent::Retry,
];

#[test]
fn every_rollout_state_with_every_event() {
    use RolloutState::{CanaryFailed, Cancelled, Cancelling, Completed, Paused, Running};
    // One row per state in `ALL`, one column per event in `EVENTS`.
    let run = Some(Running);
    let stop = Some(Cancelled);
    let cancel = Some(Cancelling);
    let table = [
        [
            Some(Paused),
            run,
            cancel,
            None,
            Some(CanaryFailed),
            Some(Completed),
            run,
        ],
        [
            Some(Paused),
            run,
            cancel,
            None,
            Some(CanaryFailed),
            Some(Completed),
            Some(Paused),
        ],
        [None, None, cancel, None, stop, stop, stop],
        [None, None, None, run, None, None, None],
        [None, None, None, run, None, None, None],
        [None; 7],
    ];
    for (state, row) in RolloutState::ALL.into_iter().zip(table) {
        for (event, expected) in EVENTS.into_iter().zip(row) {
            assert_eq!(next_rollout(state, event), expected, "{state:?} {event:?}");
        }
    }
}

#[test]
fn every_tenant_state_with_every_event() {
    use TenantState::{Done, Failed, Gone, Pending, Running, Skipped};
    let again = Some(Pending);
    let table = [
        [Some(Running), None, None, None, None, None, None],
        [
            None,
            Some(Done),
            Some(Failed),
            Some(Skipped),
            Some(Gone),
            again,
            None,
        ],
        [None; 7],
        [None, None, None, None, None, None, again],
        [None, None, None, None, None, None, again],
        [None; 7],
    ];
    for (state, row) in TenantState::ALL.into_iter().zip(table) {
        for (event, expected) in TENANT_EVENTS.into_iter().zip(row) {
            assert_eq!(next_tenant(state, event), expected, "{state:?} {event:?}");
        }
    }
}

#[test]
fn every_state_is_stored_and_read_back_as_itself() {
    for (i, state) in RolloutState::ALL.into_iter().enumerate() {
        assert_eq!(RolloutState::parse(state.as_str()), Some(state));
        assert_eq!(state as usize, i);
    }
    for (i, state) in TenantState::ALL.into_iter().enumerate() {
        assert_eq!(TenantState::parse(state.as_str()), Some(state));
        // `Counts` is indexed by it.
        assert_eq!(state as usize, i);
    }
    for unknown in ["", "Running", "active"] {
        assert_eq!(RolloutState::parse(unknown), None);
        assert_eq!(TenantState::parse(unknown), None);
    }
}

/// Every combination of 0, 1 or 2 tenants in each of the six states.
fn every_count() -> Vec<Counts> {
    let mut all = vec![Counts::default()];
    for state in TenantState::ALL {
        all = all
            .into_iter()
            .flat_map(|counts| {
                (0..3).map(move |n| {
                    let mut counts = counts;
                    counts.add(state, n);
                    counts
                })
            })
            .collect();
    }
    all
}

/// All 729 x 729 tallies: the rules the rollout promises, stated without the code's own helpers.
#[test]
fn every_tally_keeps_the_canary_rule_and_never_ends_early() {
    let every = every_count();
    assert_eq!(every.len(), 729);
    for canary in &every {
        let n = |state| canary.of(state);
        let chosen = TenantState::ALL.into_iter().map(n).sum::<u64>() > 0;
        let bad = n(TenantState::Failed) > 0;
        let open = n(TenantState::Pending) + n(TenantState::Running) > 0;
        let migrated = n(TenantState::Done) > 0;
        for rest in &every {
            let tally = Tally {
                canary: *canary,
                rest: *rest,
            };
            assert_eq!(may_start(0, &tally), !bad);
            let others = may_start(1, &tally);
            assert_eq!(others, !chosen || (!bad && !open && migrated), "{tally:?}");
            assert_eq!(others, may_start(i64::MAX, &tally));

            let running = n(TenantState::Running) + rest.of(TenantState::Running) > 0;
            let pending = n(TenantState::Pending) + rest.of(TenantState::Pending) > 0;
            let hopeless = chosen && (bad || (!open && !migrated));
            let expected = match (running, hopeless, pending) {
                (true, _, _) => None,
                (false, true, _) => Some(RolloutEvent::CanaryFailed),
                (false, false, false) => Some(RolloutEvent::AllDone),
                (false, false, true) => Some(RolloutEvent::Idle),
            };
            assert_eq!(judge(&tally), expected, "{tally:?}");
            // An idle rollout can always start a tenant, so its worker never waits for ever.
            if expected == Some(RolloutEvent::Idle) {
                let batch = i64::from(n(TenantState::Pending) == 0);
                assert!(may_start(batch, &tally), "{tally:?}");
            }
        }
    }
}
