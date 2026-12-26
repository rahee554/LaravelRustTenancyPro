//! Where a move is, as its row in `tenant_moves` says it.

use std::fmt;
use std::str::FromStr;

/// The state of one move. The central record of the tenant names the old database up to
/// [`Verified`](Self::Verified) and the new one from [`Switched`](Self::Switched): both change in
/// one transaction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum MoveState {
    /// Written down. The tenant may be in maintenance.
    #[default]
    Open,
    /// The new database may exist.
    Creating,
    /// The new database holds the same data, by every check.
    Verified,
    /// The tenant is on the new database and may still be in maintenance.
    Switched,
    /// Finished. The old database is kept.
    Done,
    /// Given up: what this move made is being removed.
    Cleaning,
    /// Given up, with nothing left behind.
    Aborted,
    /// On the way back to the old database. The tenant is still on the new one.
    Returning,
    /// Back on the old database; the tenant may still be in maintenance.
    BackSwitched,
    /// Back on the old database. The new one is kept.
    Returned,
    /// The kept database is being removed.
    Discarding,
    /// Finished, with one database left.
    Discarded,
}

impl MoveState {
    /// Every state.
    pub const ALL: [Self; 12] = [
        Self::Open,
        Self::Creating,
        Self::Verified,
        Self::Switched,
        Self::Done,
        Self::Cleaning,
        Self::Aborted,
        Self::Returning,
        Self::BackSwitched,
        Self::Returned,
        Self::Discarding,
        Self::Discarded,
    ];

    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Creating => "creating",
            Self::Verified => "verified",
            Self::Switched => "switched",
            Self::Done => "done",
            Self::Cleaning => "cleaning",
            Self::Aborted => "aborted",
            Self::Returning => "returning",
            Self::BackSwitched => "back_switched",
            Self::Returned => "returned",
            Self::Discarding => "discarding",
            Self::Discarded => "discarded",
        }
    }

    /// Whether nothing is left to do. A tenant has at most one move that has not ended.
    pub fn has_ended(self) -> bool {
        matches!(
            self,
            Self::Done | Self::Aborted | Self::Returned | Self::Discarded
        )
    }

    /// Whether the tenant's record names the new database.
    pub fn is_on_new(self, kept: Kept) -> bool {
        match self {
            Self::Switched | Self::Done | Self::Returning => true,
            Self::Discarding | Self::Discarded => kept != Kept::New,
            _ => false,
        }
    }

    /// Whether `next` may follow. Every other change is refused, also by the statement that
    /// writes it.
    pub(super) fn may_become(self, next: Self) -> bool {
        use MoveState as S;
        matches!(
            (self, next),
            (S::Open, S::Creating | S::Cleaning)
                | (S::Creating, S::Verified | S::Cleaning)
                | (S::Verified, S::Switched | S::Cleaning)
                | (S::Switched, S::Done | S::Returning)
                | (S::Done, S::Returning | S::Discarding)
                | (S::Cleaning, S::Aborted)
                | (S::Returning, S::BackSwitched | S::Switched)
                | (S::BackSwitched, S::Returned)
                | (S::Returned, S::Discarding)
                | (S::Discarding, S::Discarded)
        )
    }
}

impl fmt::Display for MoveState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The text names no state. Never read as a default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnknownState;

impl FromStr for MoveState {
    type Err = UnknownState;

    fn from_str(text: &str) -> Result<Self, UnknownState> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == text)
            .ok_or(UnknownState)
    }
}

/// Which database is kept beside the one the tenant is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Kept {
    /// None, or the move has not ended.
    #[default]
    Nothing,
    /// The one the tenant was on before.
    Old,
    /// The one the move made, after going back.
    New,
}

impl Kept {
    pub(super) fn as_str(self) -> Option<&'static str> {
        match self {
            Self::Nothing => None,
            Self::Old => Some("old"),
            Self::New => Some("new"),
        }
    }

    pub(super) fn parse(text: Option<&str>) -> Result<Self, UnknownState> {
        match text {
            None => Ok(Self::Nothing),
            Some("old") => Ok(Self::Old),
            Some("new") => Ok(Self::New),
            Some(_) => Err(UnknownState),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_is_stored_by_a_name_of_its_own() {
        for state in MoveState::ALL {
            assert_eq!(state.as_str().parse(), Ok(state));
        }
        for text in ["", "DONE", "done ", "unknown"] {
            assert!(text.parse::<MoveState>().is_err(), "{text:?}");
        }
        for kept in [Kept::Nothing, Kept::Old, Kept::New] {
            assert_eq!(Kept::parse(kept.as_str()), Ok(kept));
        }
        assert!(Kept::parse(Some("source")).is_err());
    }

    /// The new database is only ever named after `Verified`, and an aborted move is final.
    #[test]
    fn only_a_verified_move_is_switched() {
        let into = |next: MoveState| -> Vec<MoveState> {
            MoveState::ALL
                .into_iter()
                .filter(|state| state.may_become(next))
                .collect()
        };
        assert_eq!(
            into(MoveState::Switched),
            [MoveState::Verified, MoveState::Returning]
        );
        assert_eq!(into(MoveState::Verified), [MoveState::Creating]);
        assert_eq!(into(MoveState::BackSwitched), [MoveState::Returning]);
        for last in [MoveState::Aborted, MoveState::Discarded] {
            assert!(!MoveState::ALL.into_iter().any(|next| last.may_become(next)));
        }
    }
}
