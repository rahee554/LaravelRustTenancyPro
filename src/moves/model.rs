//! The world of `model_tests.rs`: a tenant, its databases and the journal as plain values, with a
//! fault at any call.

use std::cell::{Cell, RefCell};

use futures_util::FutureExt as _;

use super::error::{MoveError, MoveResult};
use super::journal::Move;
use super::state::{Kept, MoveState};
use super::steps::{self, World};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct New {
    pub(super) full: bool,
    /// It holds what the source holds now.
    pub(super) fresh: bool,
}

/// What outlives a process.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Stored {
    pub(super) copy: bool,
    pub(super) on_new: bool,
    pub(super) old: bool,
    pub(super) new: Option<New>,
    /// The move's own maintenance entry, by the move's id.
    pub(super) quiet: Option<u32>,
    pub(super) state: Option<(MoveState, Kept)>,
    /// The id of the last move and the run that owns it.
    pub(super) id: u32,
    pub(super) run: u32,
    /// A switch the server has received and not yet applied, of this run.
    pub(super) late: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Command {
    Run,
    Abort,
    Back,
    Discard,
}
pub(super) const COMMANDS: [Command; 4] = [
    Command::Run,
    Command::Abort,
    Command::Back,
    Command::Discard,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fault {
    CrashBefore,
    CrashAfter,
    ErrorBefore,
    /// It worked and its answer was lost.
    ErrorAfter,
    /// Of a central transaction: reported as failed while the server still works on it.
    Late,
    /// The process stands still, and another command runs from start to end, before the call.
    Pause(Command),
    /// The same between the call's check that the move is still its own and what it does.
    PauseInside(Command),
}

pub(super) struct Model<'a> {
    pub(super) stored: &'a RefCell<Stored>,
    pub(super) calls: Cell<usize>,
    pub(super) fault: Option<(usize, Fault)>,
    pub(super) dead: Cell<bool>,
    pub(super) holds: Cell<bool>,
    pub(super) run: u32,
}

pub(super) fn broken() -> MoveError {
    MoveError::failed("injected")
}

impl<'a> Model<'a> {
    pub(super) fn new(
        stored: &'a RefCell<Stored>,
        fault: Option<(usize, Fault)>,
        run: u32,
    ) -> Self {
        Self {
            stored,
            calls: Cell::new(0),
            fault,
            dead: Cell::new(false),
            holds: Cell::new(false),
            run,
        }
    }

    /// Something else happens in the world: requests are answered whenever they may be.
    fn world_goes_on(&self) {
        let mut s = self.stored.borrow_mut();
        if s.quiet.is_none()
            && !self.holds.get()
            && !s.on_new
            && !s.copy
            && let Some(new) = &mut s.new
        {
            new.fresh = false;
        }
        assert!(s.on_new || s.old, "the tenant's database is gone: {s:?}");
        if s.on_new {
            assert!(
                s.new.is_some_and(|new| new.full),
                "not a whole database: {s:?}"
            );
        }
    }

    fn other(&self, command: Command) {
        let nested = Model::new(self.stored, None, self.run + 1);
        let _ = nested.command(command);
    }

    /// One call: `checked` says whether it first asks that the move is this run's.
    fn call<T>(
        &self,
        id: Option<u32>,
        act: impl FnOnce(&mut Stored) -> MoveResult<T>,
    ) -> MoveResult<T> {
        if self.dead.get() {
            return Err(broken());
        }
        let at = self.calls.get();
        self.calls.set(at + 1);
        let fault = self.fault.filter(|(call, _)| *call == at).map(|(_, f)| f);
        if let Some(Fault::Pause(command)) = fault {
            self.other(command);
        }
        if fault == Some(Fault::CrashBefore) {
            self.dead.set(true);
            self.holds.set(false);
            return Err(broken());
        }
        if fault == Some(Fault::ErrorBefore) {
            return Err(broken());
        }
        if let Some(id) = id {
            let s = self.stored.borrow();
            if s.id != id || s.run != self.run {
                return Err(MoveError::refused("not this run's"));
            }
        }
        if let Some(Fault::PauseInside(command)) = fault {
            self.other(command);
        }
        let done = act(&mut self.stored.borrow_mut());
        self.world_goes_on();
        match fault {
            Some(Fault::CrashAfter) => {
                self.dead.set(true);
                self.holds.set(false);
                Err(broken())
            }
            Some(Fault::ErrorAfter) => Err(broken()),
            _ => done,
        }
    }

    fn is_late(&self) -> bool {
        self.fault == Some((self.calls.get(), Fault::Late))
    }

    pub(super) fn row(s: &Stored) -> Option<Move> {
        let (state, kept) = s.state?;
        Some(Move {
            id: s.id.to_string(),
            tenant: "a".into(),
            from_tenant: s.copy.then(|| "b".into()),
            run: s.run.to_string(),
            state,
            kept,
            ..Move::default()
        })
    }

    fn apply_switch(s: &mut Stored) {
        let new = s.new.expect("switched to a database that is not there");
        assert!(new.full && new.fresh, "switched to {new:?}");
        assert!(s.old && (s.copy || s.quiet.is_some()), "{s:?}");
        s.on_new = true;
        s.state = Some((MoveState::Switched, Kept::Nothing));
    }

    /// A conditional write waits for the row, so a late commit happens before it.
    pub(super) fn settle(s: &mut Stored) {
        if let Some(run) = s.late.take()
            && run == s.run
            && matches!(s.state, Some((MoveState::Verified, _)))
        {
            Self::apply_switch(s);
        }
    }

    pub(super) fn command(&self, command: Command) -> MoveResult<Move> {
        match command {
            Command::Run => steps::run(self).now_or_never(),
            Command::Abort => steps::abort(self).now_or_never(),
            Command::Back => steps::back(self).now_or_never(),
            Command::Discard => steps::discard(self).now_or_never(),
        }
        .expect("the model never waits")
    }
}

pub(super) fn id_of(m: &Move) -> Option<u32> {
    m.id.parse().ok()
}

impl World for Model<'_> {
    async fn latest(&self) -> MoveResult<Option<Move>> {
        self.call(None, |s| Ok(Self::row(s)))
    }

    async fn reload(&self, m: &Move) -> MoveResult<Move> {
        // An older move that a later one follows had ended.
        self.call(None, |s| {
            Ok(if id_of(m) == Some(s.id) {
                Self::row(s).expect("a move")
            } else {
                Move {
                    state: MoveState::Aborted,
                    run: "another".into(),
                    ..m.clone()
                }
            })
        })
    }

    async fn check(&self) -> MoveResult {
        self.call(None, |_| Ok(()))
    }

    async fn open(&self) -> MoveResult<Move> {
        self.call(None, |s| {
            Self::settle(s);
            if let Some((state, kept)) = s.state {
                let kept = kept != Kept::Nothing && state != MoveState::Discarded;
                if !state.has_ended() || kept || (s.copy && s.on_new) {
                    return Err(MoveError::refused("there is one"));
                }
                assert!(
                    s.quiet.is_none(),
                    "an ended move left maintenance on: {s:?}"
                );
                if s.on_new {
                    // The tenant's database is now the source.
                    s.on_new = false;
                    s.old = true;
                    s.new = None;
                }
                assert!(s.new.is_none(), "a database was left behind: {s:?}");
            }
            s.id += 1;
            s.run = self.run;
            s.state = Some((MoveState::Open, Kept::Nothing));
            Ok(Self::row(s).expect("a move"))
        })
    }

    async fn take(&self, m: Move) -> MoveResult<Move> {
        self.call(None, |s| {
            Self::settle(s);
            if id_of(&m) != Some(s.id) || m.run != s.run.to_string() {
                return Err(MoveError::refused("changed"));
            }
            s.run = self.run;
            Ok(Self::row(s).expect("a move"))
        })
    }

    async fn step(&self, m: &mut Move, to: MoveState) -> MoveResult {
        let from = m.state;
        assert!(from.may_become(to), "{from} -> {to}");
        let copy = m.is_copy();
        self.call(id_of(m), |s| {
            Self::settle(s);
            if s.state.map(|(state, _)| state) != Some(from) {
                return Err(MoveError::refused("another state"));
            }
            let kept = match to {
                MoveState::Done if !copy => Kept::Old,
                MoveState::Returned => Kept::New,
                _ => s.state.map_or(Kept::Nothing, |(_, kept)| kept),
            };
            s.state = Some((to, kept));
            Ok(())
        })?;
        m.state = to;
        Ok(())
    }

    async fn quiet(&self, m: &Move) -> MoveResult {
        self.call(id_of(m), |s| {
            if !s.copy {
                s.quiet = id_of(m);
            }
            Ok(())
        })
    }

    async fn resume(&self, m: &Move) -> MoveResult {
        self.call(None, |s| {
            if s.quiet == id_of(m) {
                s.quiet = None;
            }
            Ok(())
        })
    }

    async fn create(&self, m: &Move) -> MoveResult {
        self.call(id_of(m), |s| {
            // Every move has a name of its own; the model has room for one.
            if s.id == id_of(m).unwrap_or(0) {
                s.new = Some(New {
                    full: false,
                    fresh: false,
                });
            }
            Ok(())
        })
    }

    async fn fill(&self, m: &mut Move) -> MoveResult {
        let id = id_of(m);
        self.call(id, |s| {
            if s.id != id.unwrap_or(0) || s.on_new || s.new.is_none() {
                return Err(MoveError::refused("the new database is gone"));
            }
            self.holds.set(true);
            // It is equal only while nobody can write to the source.
            let fresh = s.copy || s.quiet.is_some();
            s.new = Some(New { full: true, fresh });
            Ok(())
        })
    }

    async fn switch(&self, m: &mut Move) -> MoveResult {
        if self.is_late() {
            self.calls.set(self.calls.get() + 1);
            self.stored.borrow_mut().late = Some(self.run);
            return Err(broken());
        }
        self.call(id_of(m), |s| {
            Self::settle(s);
            if s.state != Some((MoveState::Verified, Kept::Nothing)) {
                return Err(MoveError::refused("another state"));
            }
            Self::apply_switch(s);
            Ok(())
        })?;
        m.state = MoveState::Switched;
        Ok(())
    }

    async fn switch_back(&self, m: &mut Move) -> MoveResult {
        self.call(id_of(m), |s| {
            if !matches!(s.state, Some((MoveState::Returning, _))) {
                return Err(MoveError::refused("another state"));
            }
            assert!(s.old && s.quiet.is_some(), "{s:?}");
            s.on_new = false;
            s.state = Some((MoveState::BackSwitched, Kept::Nothing));
            Ok(())
        })?;
        m.state = MoveState::BackSwitched;
        Ok(())
    }

    async fn release(&self) {
        self.holds.set(false);
        if !self.dead.get() {
            self.world_goes_on();
        }
    }

    async fn probe(&self, _: &Move) -> MoveResult {
        self.call(None, |_| Ok(()))
    }

    async fn drop_new(&self, m: &Move) -> MoveResult {
        let id = id_of(m);
        self.call(None, |s| {
            if Some(s.id) == id {
                assert!(!s.on_new, "dropped the tenant's database: {s:?}");
                s.new = None;
            }
            Ok(())
        })
    }

    async fn back_up_kept(&self, m: &Move) -> MoveResult {
        self.call(id_of(m), |_| Ok(()))
    }

    async fn drop_kept(&self, m: &Move) -> MoveResult {
        self.call(id_of(m), |s| {
            assert!(
                matches!(
                    s.state,
                    Some((MoveState::Discarding | MoveState::Discarded, _))
                ),
                "{s:?}"
            );
            match s.state {
                Some((_, Kept::Old)) => {
                    assert!(s.on_new, "{s:?}");
                    s.old = false;
                }
                Some((_, Kept::New)) => {
                    assert!(!s.on_new, "{s:?}");
                    s.new = None;
                }
                _ => panic!("nothing is kept: {s:?}"),
            }
            Ok(())
        })
    }

    async fn let_go(&self, _: &Move) {}
}
