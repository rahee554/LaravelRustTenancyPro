//! The order of a move. Everything it does to a database or a table is one call of [`World`], so
//! `model_tests.rs` can stop it before and after each of them.

use super::error::{MoveError, MoveResult};
use super::journal::Move;
use super::state::{Kept, MoveState};

/// What a move does. Every call may fail, and may have worked although it reports a failure.
pub(super) trait World {
    /// The tenant's last move.
    async fn latest(&self) -> MoveResult<Option<Move>>;
    /// The move as it is stored now.
    async fn reload(&self, m: &Move) -> MoveResult<Move>;
    /// Everything that can be checked before anything is made or changed.
    async fn check(&self) -> MoveResult;
    /// Writes a new move down, unless the tenant has an unfinished one or a kept database.
    async fn open(&self) -> MoveResult<Move>;
    /// Makes the move this run's own. Refused while another run is at work on it.
    async fn take(&self, m: Move) -> MoveResult<Move>;
    /// Writes the next state down, only when the stored move is still in `m`'s state and this
    /// run's own.
    async fn step(&self, m: &mut Move, to: MoveState) -> MoveResult;
    /// The tenant into maintenance, until running requests and jobs are over.
    async fn quiet(&self, m: &Move) -> MoveResult;
    /// Ends the maintenance this move began, and no other.
    async fn resume(&self, m: &Move) -> MoveResult;
    async fn create(&self, m: &Move) -> MoveResult;
    /// Migrates, clones and verifies, and holds the source against writes until
    /// [`release`](Self::release).
    async fn fill(&self, m: &mut Move) -> MoveResult;
    /// The tenant's record names the new database and the move is `Switched`, in one transaction.
    async fn switch(&self, m: &mut Move) -> MoveResult;
    /// The tenant's record names the old database again and the move is `BackSwitched`.
    async fn switch_back(&self, m: &mut Move) -> MoveResult;
    async fn release(&self);
    /// Opens the tenant's database the way a request does.
    async fn probe(&self, m: &Move) -> MoveResult;
    /// Removes the database this move made. One that is not there counts as removed.
    async fn drop_new(&self, m: &Move) -> MoveResult;
    /// Backs the kept database up and refuses when it is not as the move left it.
    async fn back_up_kept(&self, m: &Move) -> MoveResult;
    async fn drop_kept(&self, m: &Move) -> MoveResult;
    /// This run stops here: another may go on at once.
    async fn let_go(&self, m: &Move);
}

/// A finished, earlier move that a new one must not bury.
fn refuse_kept(m: &Move) -> MoveResult {
    match m.kept {
        Kept::Nothing => Ok(()),
        _ if m.state == MoveState::Discarded => Ok(()),
        _ => Err(MoveError::refused(format!(
            "the database of the last move is still kept; remove it with \
             `tenant:discard-old {}` first",
            m.tenant
        ))),
    }
}

/// Moves the tenant, or finishes the move a run before this one left behind. One that had not
/// switched is cleaned up and begun again from nothing.
pub(super) async fn run<W: World>(w: &W) -> MoveResult<Move> {
    if let Some(before) = w.latest().await? {
        match before.state {
            state if state.has_ended() => refuse_kept(&before)?,
            MoveState::Returning => {
                return Err(MoveError::refused(
                    "the tenant is on its way back to its old database; finish that with --back, \
                     or stop it with --abort",
                ));
            }
            MoveState::Discarding => return Err(discarding()),
            _ => {
                let mut m = w.take(before).await?;
                match m.state {
                    MoveState::Switched => return finish(w, m).await,
                    MoveState::BackSwitched => return finish_back(w, m).await,
                    _ => clean(w, &mut m).await?,
                }
            }
        }
    }
    w.check().await?;
    let mut m = w.open().await?;
    match build(w, &mut m).await {
        Ok(()) => {
            w.release().await;
            finish(w, m).await
        }
        Err(why) => {
            w.release().await;
            undo(w, m, why).await
        }
    }
}

fn discarding() -> MoveError {
    MoveError::refused(
        "the kept database is being removed; run `tenant:discard-old` again to finish that",
    )
}

async fn build<W: World>(w: &W, m: &mut Move) -> MoveResult {
    w.quiet(m).await?;
    w.step(m, MoveState::Creating).await?;
    w.create(m).await?;
    w.fill(m).await?;
    w.step(m, MoveState::Verified).await?;
    w.switch(m).await
}

/// After a failed step. What the journal says counts, not what the failed call said.
async fn undo<W: World>(w: &W, m: Move, why: MoveError) -> MoveResult<Move> {
    let mut now = match w.reload(&m).await {
        Ok(now) => now,
        Err(_) => return Err(why.and("the state of the move cannot be read; run it again")),
    };
    if now.run != m.run {
        return Err(lost(w, &now, why).await);
    }
    if now.state == MoveState::Switched {
        return finish(w, now).await;
    }
    let cleaned = clean(w, &mut now).await;
    if cleaned.is_err()
        && let Ok(again) = w.reload(&m).await
        && again.run == m.run
        && again.state == MoveState::Switched
    {
        // The failed switch was still under way in the server.
        return finish(w, again).await;
    }
    w.let_go(&now).await;
    Err(match cleaned {
        Ok(()) => why.and("nothing has changed: the tenant is on its database as before"),
        Err(left) => why.and(&format!(
            "the tenant is on its database as before, but not everything was cleaned up ({left}); \
             run it again or use --abort"
        )),
    })
}

/// Another run took the move over while this one was held up. What this one did since then is
/// undone when the other run has ended the move; otherwise the other one does it.
async fn lost<W: World>(w: &W, now: &Move, why: MoveError) -> MoveError {
    if now.state.has_ended() {
        let _ = w.resume(now).await;
        if now.state == MoveState::Aborted {
            let _ = w.drop_new(now).await;
        }
    }
    why.and("another run has taken this move over")
}

/// Undoes a move that has not switched. The state is written first: from then on the switch, which
/// asks for `Verified`, cannot happen.
async fn clean<W: World>(w: &W, m: &mut Move) -> MoveResult {
    if m.state != MoveState::Cleaning {
        w.step(m, MoveState::Cleaning).await?;
    }
    w.resume(m).await?;
    w.drop_new(m).await?;
    w.step(m, MoveState::Aborted).await
}

/// After the switch: nothing here can lose data, and every step may be repeated.
async fn finish<W: World>(w: &W, mut m: Move) -> MoveResult<Move> {
    let done = async {
        w.probe(&m).await?;
        w.resume(&m).await?;
        w.step(&mut m, MoveState::Done).await
    }
    .await;
    let note = "the tenant's record names the new database, but the move is not finished; run it \
                again, or go back with --back";
    ended(w, m, done, MoveState::Done, note).await
}

async fn finish_back<W: World>(w: &W, mut m: Move) -> MoveResult<Move> {
    let done = async {
        w.probe(&m).await?;
        w.resume(&m).await?;
        w.step(&mut m, MoveState::Returned).await
    }
    .await;
    let note = "the tenant's record names the old database again, but this is not finished; run \
                --back again";
    ended(w, m, done, MoveState::Returned, note).await
}

/// The end of a run that wanted `goal`. A step whose answer was lost may have been written.
async fn ended<W: World>(
    w: &W,
    m: Move,
    done: MoveResult,
    goal: MoveState,
    note: &str,
) -> MoveResult<Move> {
    let Err(why) = done else { return Ok(m) };
    match w.reload(&m).await {
        Ok(now) if now.state == goal && now.run == m.run => return Ok(now),
        Ok(now) if now.run != m.run => return Err(lost(w, &now, why).await),
        _ => {}
    }
    w.let_go(&m).await;
    Err(why.and(note))
}

/// `--abort`: undoes a move that has not switched, and finishes one that has.
pub(super) async fn abort<W: World>(w: &W) -> MoveResult<Move> {
    let nothing = || MoveError::refused("the tenant has no unfinished move");
    let before = w.latest().await?.ok_or_else(nothing)?;
    if before.state.has_ended() {
        return Err(nothing());
    }
    if before.state == MoveState::Discarding {
        return Err(discarding());
    }
    let mut m = w.take(before).await?;
    match m.state {
        MoveState::Returning => {
            w.step(&mut m, MoveState::Switched).await?;
            finish(w, m).await
        }
        MoveState::Switched => finish(w, m).await,
        MoveState::BackSwitched => finish_back(w, m).await,
        _ => {
            let cleaned = clean(w, &mut m).await;
            if cleaned.is_err() {
                w.let_go(&m).await;
            }
            cleaned.map(|()| m)
        }
    }
}

/// `--back`: the tenant's record names the old database again, which is as the move left it.
pub(super) async fn back<W: World>(w: &W) -> MoveResult<Move> {
    let nothing =
        || MoveError::refused("the tenant has no finished move with its old database kept");
    let before = w.latest().await?.ok_or_else(nothing)?;
    let possible = match before.state {
        MoveState::Done => before.kept == Kept::Old,
        MoveState::Switched => !before.is_copy(),
        MoveState::Returning | MoveState::BackSwitched => true,
        _ => false,
    };
    if !possible {
        return Err(nothing());
    }
    let mut m = w.take(before).await?;
    if m.state == MoveState::BackSwitched {
        return finish_back(w, m).await;
    }
    let done = async {
        if m.state != MoveState::Returning {
            w.step(&mut m, MoveState::Returning).await?;
        }
        w.quiet(&m).await?;
        w.switch_back(&mut m).await
    }
    .await;
    if let Err(why) = done {
        match w.reload(&m).await {
            Ok(now) if now.run != m.run => return Err(lost(w, &now, why).await),
            Ok(now) if now.state == MoveState::BackSwitched => m = now,
            _ => {
                w.let_go(&m).await;
                return Err(why.and(
                    "the tenant is still on its new database; run --back again, or stay there \
                     with --abort",
                ));
            }
        }
    }
    finish_back(w, m).await
}

/// `tenant:discard-old`: a backup of the kept database, then its removal.
pub(super) async fn discard<W: World>(w: &W) -> MoveResult<Move> {
    let nothing = || MoveError::refused("no database is kept from a move of this tenant");
    let before = w.latest().await?.ok_or_else(nothing)?;
    let kept = match before.state {
        MoveState::Done | MoveState::Returned => before.kept != Kept::Nothing,
        MoveState::Discarding => true,
        _ => false,
    };
    if !kept {
        return Err(nothing());
    }
    let mut m = w.take(before).await?;
    let done = async {
        if m.state != MoveState::Discarding {
            w.back_up_kept(&m).await?;
            w.step(&mut m, MoveState::Discarding).await?;
        }
        w.drop_kept(&m).await?;
        w.step(&mut m, MoveState::Discarded).await
    }
    .await;
    ended(w, m, done, MoveState::Discarded, "run the command again").await
}
