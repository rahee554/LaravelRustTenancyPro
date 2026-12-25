//! What an action does, decided from what was found. Pure, so every input is tested.

use super::{Found, Login};

/// A `tenant:db-users` action that changes something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Give a tenant on the shared server login an account of its own.
    Create,
    /// Make the account in use work again.
    Repair,
    /// Move the tenant to a new password. The previous account keeps working.
    Rotate,
    /// Drop the previous account, once every server has reloaded the tenant.
    Retire,
}

/// The login the tenant row names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Current {
    /// None: the shared server login.
    None,
    /// One of this crate's two names, by index.
    Own(usize),
    /// Another name: supplied by the operator.
    Foreign,
}

/// The inputs of [`plan`]. `login` matters only for `Own`. `other` is the name not in use (the
/// first name for `None`).
#[derive(Debug, Clone, Copy)]
pub(super) struct Facts {
    pub(super) current: Current,
    pub(super) login: Login,
    pub(super) other: Found,
    /// The operator named this one tenant and accepted that `repair` may drop its spare account.
    pub(super) replace_confirmed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Plan {
    /// Done already; say why.
    Nothing(&'static str),
    Refuse(&'static str),
    /// Make the spare name (after dropping it when `replace`) and point the row at it.
    Switch {
        replace: bool,
    },
    /// Apply the grants of the account in use again.
    Regrant,
    /// Drop the spare account.
    Retire,
}

const TAKEN: &str = "an account with this tenant's account name exists that this command did not \
    make; it is left alone (check it and drop it by hand)";
const OPERATOR: &str = "the tenant logs in with an operator-supplied account, which is left alone";
const NO_OWN: &str = "the tenant has no account of its own; run create";
const BROKEN: &str = "the account in use does not work; run repair first";
const RETIRE_FIRST: &str = "the previous account still exists; run retire once every server has \
    reloaded the tenant, then rotate";
const SPARE_IN_USE: &str = "the login was refused and the previous account still exists; repair \
    would drop it, and running servers may still use it. Check that the login is also refused from \
    a host the account allows, then run `repair <id> --confirm=<id> --force` (never with --all)";

pub(super) fn plan(action: Action, facts: Facts) -> Plan {
    let make = || match facts.other {
        Found::Missing => Plan::Switch { replace: false },
        Found::Ours => Plan::Switch { replace: true },
        Found::Foreign => Plan::Refuse(TAKEN),
    };
    let works = facts.login == Login::Works;
    match (action, facts.current) {
        (Action::Create, Current::None) => make(),
        (Action::Create, Current::Own(_)) if works => {
            Plan::Nothing("already has an account of its own")
        }
        (Action::Create, Current::Own(_)) => Plan::Refuse(BROKEN),
        (Action::Create | Action::Repair | Action::Rotate, Current::Foreign) => {
            Plan::Refuse(OPERATOR)
        }
        (Action::Repair | Action::Rotate, Current::None) => Plan::Refuse(NO_OWN),
        // A refusal can come from where this runs (the account's host pattern), while servers
        // that have not reloaded the tenant still log in with the spare.
        (Action::Repair, Current::Own(_)) if facts.login == Login::Refused => match facts.other {
            Found::Ours if !facts.replace_confirmed => Plan::Refuse(SPARE_IN_USE),
            _ => make(),
        },
        (Action::Repair, Current::Own(_)) => Plan::Regrant,
        (Action::Rotate | Action::Retire, Current::Own(_)) if !works => Plan::Refuse(BROKEN),
        (Action::Rotate, Current::Own(_)) => match facts.other {
            Found::Missing => Plan::Switch { replace: false },
            Found::Ours => Plan::Refuse(RETIRE_FIRST),
            Found::Foreign => Plan::Refuse(TAKEN),
        },
        (Action::Retire, Current::None | Current::Foreign) => {
            Plan::Nothing("has no account of its own; nothing to retire")
        }
        (Action::Retire, Current::Own(_)) => match facts.other {
            Found::Missing => Plan::Nothing("no previous account; nothing to retire"),
            Found::Ours => Plan::Retire,
            Found::Foreign => Plan::Refuse(TAKEN),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All 4 actions x 4 kinds of current login x 3 login results x 3 spare states, each with
    /// and without the confirmation.
    #[test]
    fn no_input_touches_a_foreign_account_or_drops_a_needed_one() {
        let actions = [
            Action::Create,
            Action::Repair,
            Action::Rotate,
            Action::Retire,
        ];
        let currents = [
            Current::None,
            Current::Own(0),
            Current::Own(1),
            Current::Foreign,
        ];
        let logins = [Login::Works, Login::Refused, Login::Denied];
        let spares = [Found::Missing, Found::Ours, Found::Foreign];
        let mut cases = 0;
        for action in actions {
            for current in currents {
                for login in logins {
                    for other in spares {
                        let [without, with] = [false, true].map(|replace_confirmed| {
                            cases += 1;
                            let facts = Facts {
                                current,
                                login,
                                other,
                                replace_confirmed,
                            };
                            let made = plan(action, facts);
                            check(action, facts, made);
                            made
                        });
                        // The confirmation changes one decision only.
                        let needs_it = action == Action::Repair
                            && matches!(current, Current::Own(_))
                            && login == Login::Refused
                            && other == Found::Ours;
                        if needs_it {
                            assert_eq!(without, Plan::Refuse(SPARE_IN_USE));
                            assert_eq!(with, Plan::Switch { replace: true });
                        } else {
                            assert_eq!(without, with, "{action:?} {current:?} {login:?} {other:?}");
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 288);
    }

    fn check(action: Action, facts: Facts, made: Plan) {
        let at = format!("{action:?} {facts:?} -> {made:?}");
        let own = matches!(facts.current, Current::Own(_));
        // A name this command did not mark is never dropped or re-made.
        if facts.other == Found::Foreign {
            assert!(!matches!(made, Plan::Switch { .. } | Plan::Retire), "{at}");
        }
        if facts.current == Current::Foreign {
            assert!(matches!(made, Plan::Refuse(_) | Plan::Nothing(_)), "{at}");
        }
        match made {
            // `replace` drops exactly when a marked account is in the way.
            Plan::Switch { replace } => {
                assert_eq!(replace, facts.other == Found::Ours, "{at}");
                assert!(action != Action::Retire, "{at}");
                assert!(facts.current == Current::None || own, "{at}");
                // Repair drops a spare only when the operator confirmed it for this tenant.
                if action == Action::Repair && replace {
                    assert!(facts.replace_confirmed, "{at}");
                }
                // A working account is replaced only by rotate, which destroys nothing.
                if own && facts.login == Login::Works {
                    assert!(action == Action::Rotate && !replace, "{at}");
                }
                if facts.current == Current::None {
                    assert_eq!(action, Action::Create, "{at}");
                }
            }
            // Only the spare is dropped, and only while the account in use works.
            Plan::Retire => {
                assert!(own && facts.login == Login::Works, "{at}");
                assert_eq!((action, facts.other), (Action::Retire, Found::Ours), "{at}");
            }
            Plan::Regrant => {
                assert!(own && action == Action::Repair, "{at}");
                assert!(facts.login != Login::Refused, "{at}");
            }
            Plan::Nothing(_) | Plan::Refuse(_) => {}
        }
    }
}
