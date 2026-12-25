//! What happens to one row of a tenant table. Pure, so every case is tested.

/// The tenant's row under a key, compared with the central one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Existing {
    Absent,
    /// Equal to the central row, or present while there is no central row.
    Same,
    Different,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    /// Insert the row and record it as the sync's.
    Insert,
    Update,
    Unchanged,
    /// A row the sync did not write is in the way.
    Conflict,
    /// Delete the row and its record.
    Delete,
    /// A row the sync wrote has no central row, and deleting was not asked for.
    Stale,
    /// The record has no row any more.
    Forget,
    Nothing,
}

/// `wanted`: the central row is chosen for this tenant. `ours`: the sync inserted the tenant's row.
pub(super) fn decide(
    wanted: bool,
    existing: Existing,
    ours: bool,
    delete: bool,
    adopt: bool,
) -> Action {
    match (wanted, existing) {
        (true, Existing::Absent) => Action::Insert,
        (true, Existing::Same) => Action::Unchanged,
        (true, Existing::Different) if ours || adopt => Action::Update,
        (true, Existing::Different) => Action::Conflict,
        (false, _) if !ours => Action::Nothing,
        (false, Existing::Absent) => Action::Forget,
        (false, _) if delete => Action::Delete,
        (false, _) => Action::Stale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All 3 * 2 * 2 * 2 * 2 = 48 inputs: what a row is never allowed to lose, and what each
    /// input must give.
    #[test]
    fn every_input_gives_a_safe_action() {
        let mut seen = 0;
        for wanted in [false, true] {
            for existing in [Existing::Absent, Existing::Same, Existing::Different] {
                for ours in [false, true] {
                    for delete in [false, true] {
                        for adopt in [false, true] {
                            let action = decide(wanted, existing, ours, delete, adopt);
                            let case = (wanted, existing, ours, delete, adopt);
                            seen += 1;
                            if action == Action::Delete {
                                assert!(!wanted && ours && delete, "{case:?}");
                            }
                            if action == Action::Update {
                                assert!(wanted && (ours || adopt), "{case:?}");
                            }
                            if action == Action::Insert {
                                assert!(wanted && existing == Existing::Absent, "{case:?}");
                            }
                            let expected = if wanted {
                                match existing {
                                    Existing::Absent => Action::Insert,
                                    Existing::Same => Action::Unchanged,
                                    Existing::Different if ours || adopt => Action::Update,
                                    Existing::Different => Action::Conflict,
                                }
                            } else if !ours {
                                Action::Nothing
                            } else if existing == Existing::Absent {
                                Action::Forget
                            } else if delete {
                                Action::Delete
                            } else {
                                Action::Stale
                            };
                            assert_eq!(action, expected, "{case:?}");
                        }
                    }
                }
            }
        }
        assert_eq!(seen, 48);
    }
}
