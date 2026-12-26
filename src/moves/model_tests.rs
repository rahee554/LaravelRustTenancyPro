//! Every order of a move, exhaustively: from every state that can be reached, every command, with
//! a crash, an error, a lost answer, a late commit or a whole other command at every one of its
//! calls, until no new state appears.
//!
//! What is proven for the order in `steps.rs`: the source is never dropped while the tenant's
//! record names it; the record never names a database that is not complete and equal; the tenant
//! writes only to the database its record names; and from every state the commands lead to an end,
//! with the tenant out of maintenance and nothing left behind. What is assumed: a central
//! transaction is atomic, and [`World`]'s real calls do what `Model` says.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet, VecDeque};

use super::model::{COMMANDS, Command, Fault, Model, Stored};
use super::state::MoveState;

/// The same state under small numbers, so that the search ends.
fn normal(mut s: Stored) -> Stored {
    let own = s.quiet.map(|id| u32::from(id == s.id));
    s.quiet = own;
    s.id = 1;
    s.run = 0;
    s
}

fn start(copy: bool) -> Stored {
    Stored {
        copy,
        on_new: false,
        old: true,
        new: None,
        quiet: None,
        state: None,
        id: 1,
        run: 0,
        late: None,
    }
}

/// The commands that must bring an unfinished move to an end.
fn ways_out(state: MoveState) -> &'static [Command] {
    match state {
        MoveState::Returning => &[Command::Back, Command::Abort],
        MoveState::Discarding => &[Command::Discard],
        MoveState::Switched => &[Command::Run, Command::Abort],
        MoveState::BackSwitched => &[Command::Run, Command::Abort, Command::Back],
        _ => &[Command::Run, Command::Abort],
    }
}

fn check_ways_out(state: &Stored) {
    let Some((now, _)) = state.state else { return };
    if now.has_ended() {
        assert!(state.quiet.is_none(), "ended in maintenance: {state:?}");
        let left = now == MoveState::Aborted && state.new.is_some();
        assert!(!left, "a database was left behind: {state:?}");
        return;
    }
    for command in ways_out(now) {
        let stored = RefCell::new(state.clone());
        let out = Model::new(&stored, None, 1).command(*command);
        let after = stored.borrow();
        let ended = after.state.is_some_and(|(state, _)| state.has_ended());
        assert!(
            out.is_ok() && ended && after.quiet.is_none(),
            "{command:?} from {state:?} left {after:?}: {out:?}"
        );
    }
}

fn explore(copy: bool) -> (usize, usize, BTreeMap<MoveState, usize>) {
    let mut seen = HashSet::from([start(copy)]);
    let mut queue = VecDeque::from([start(copy)]);
    let mut runs = 0;
    let mut by_state = BTreeMap::new();
    while let Some(from) = queue.pop_front() {
        check_ways_out(&from);
        if let Some((state, _)) = from.state {
            *by_state.entry(state).or_insert(0) += 1;
        }
        for command in COMMANDS {
            let calls = {
                let stored = RefCell::new(from.clone());
                let model = Model::new(&stored, None, 1);
                let _ = model.command(command);
                model.calls.get()
            };
            let mut faults = vec![None];
            // Calls that only happen after a fault are reached from the state the fault leaves,
            // and by the second fault below.
            for at in 0..calls + 6 {
                for fault in [
                    Fault::CrashBefore,
                    Fault::CrashAfter,
                    Fault::ErrorBefore,
                    Fault::ErrorAfter,
                    Fault::Late,
                ] {
                    faults.push(Some((at, fault)));
                }
                for other in COMMANDS {
                    faults.push(Some((at, Fault::Pause(other))));
                    faults.push(Some((at, Fault::PauseInside(other))));
                }
            }
            for fault in faults {
                let stored = RefCell::new(from.clone());
                let model = Model::new(&stored, fault, 1);
                let out = model.command(command);
                runs += 1;
                if let Ok(m) = &out {
                    assert!(m.state.has_ended(), "{command:?} {fault:?}: {m:?}");
                }
                let mut after = stored.into_inner();
                if after.late.is_some() {
                    // The process is gone or gave up; the server applies it, or it is lost.
                    let mut applied = after.clone();
                    Model::settle(&mut applied);
                    let applied = normal(applied);
                    if seen.insert(applied.clone()) {
                        queue.push_back(applied);
                    }
                    after.late = None;
                }
                let after = normal(after);
                if seen.insert(after.clone()) {
                    queue.push_back(after);
                }
            }
        }
    }
    (seen.len(), runs, by_state)
}

#[test]
fn no_order_of_faults_and_commands_loses_or_strands_a_tenant() {
    let (states, runs, by_state) = explore(false);
    println!("convert: {states} states, {runs} runs, {by_state:?}");
    // The search is not empty: every state of a move is reached.
    for state in MoveState::ALL {
        assert!(by_state.contains_key(&state), "{state} was never reached");
    }
    assert!(runs > 1000, "{runs}");
}

#[test]
fn a_copy_never_leaves_half_a_tenant() {
    let (states, runs, by_state) = explore(true);
    println!("copy: {states} states, {runs} runs, {by_state:?}");
    for state in [MoveState::Cleaning, MoveState::Aborted, MoveState::Done] {
        assert!(by_state.contains_key(&state), "{state} was never reached");
    }
    assert!(!by_state.contains_key(&MoveState::Returning));
}

/// The plain way, without a fault.
#[test]
fn a_move_goes_there_and_back() {
    let stored = RefCell::new(start(false));
    let go = |run, command| Model::new(&stored, None, run).command(command);
    assert_eq!(go(1, Command::Run).unwrap().state, MoveState::Done);
    assert!(stored.borrow().on_new && stored.borrow().old);
    assert!(
        go(2, Command::Run).is_err(),
        "the old database is still kept"
    );
    assert_eq!(go(3, Command::Back).unwrap().state, MoveState::Returned);
    assert!(!stored.borrow().on_new && stored.borrow().new.is_some());
    assert_eq!(go(4, Command::Discard).unwrap().state, MoveState::Discarded);
    assert!(stored.borrow().new.is_none());
    assert_eq!(go(5, Command::Run).unwrap().state, MoveState::Done);
    assert!(go(6, Command::Abort).is_err());
}
