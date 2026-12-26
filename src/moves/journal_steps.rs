//! The writes of a run to its own move: taking it over, signs of life, and each new state.

use laravel::db::{Connection, Values, col};

use super::error::{MoveError, MoveResult};
use super::journal::{MOVES, Move, READING, WRITING, central, failed, now};
use super::place::{NEW, OLD};
use super::state::{Kept, MoveState};

/// Makes the move this run's own, unless another run reported less than `dead_after` seconds ago.
pub(super) async fn take(name: &str, mut m: Move, run: &str, dead_after: i64) -> MoveResult<Move> {
    let query = central(name)?
        .table(MOVES)
        .filter(col("token").eq(m.id.as_str()))
        .filter(col("run").eq(m.run.as_str()))
        .filter(col("state").eq(m.state.as_str()));
    let query = if m.state.has_ended() {
        query
    } else {
        query.filter(col("beat_at").le(now() - dead_after))
    };
    let changed = query
        .update(
            Values::new()
                .set("run", run)
                .set("beat_at", now())
                .set("stop_wanted", 0),
        )
        .await
        .map_err(failed(WRITING))?;
    if changed == 0 {
        return Err(MoveError::refused(format!(
            "another run is working on this move; if that process is gone, try again {dead_after} \
             seconds after its last sign of life"
        )));
    }
    run.clone_into(&mut m.run);
    Ok(m)
}

/// Asks the run that is at work to stop. It undoes what it did.
pub(super) async fn ask_to_stop(name: &str, m: &Move) -> MoveResult<bool> {
    let changed = central(name)?
        .table(MOVES)
        .filter(col("token").eq(m.id.as_str()))
        .filter(col("active").eq(1))
        .update(Values::new().set("stop_wanted", 1))
        .await
        .map_err(failed(WRITING))?;
    Ok(changed > 0)
}

/// A sign of life. `None`: the move is not this run's any more; `Some(true)`: it is to stop.
pub(super) async fn beat(name: &str, m: &Move) -> MoveResult<Option<bool>> {
    let conn = central(name)?;
    let own = || {
        conn.table(MOVES)
            .filter(col("token").eq(m.id.as_str()))
            .filter(col("run").eq(m.run.as_str()))
    };
    own()
        .update(Values::new().set("beat_at", now()))
        .await
        .map_err(failed(WRITING))?;
    let row = own()
        .select(["stop_wanted"])
        .use_write_connection()
        .first::<(i64,)>()
        .await
        .map_err(failed(READING))?;
    Ok(row.map(|(stop,)| stop != 0))
}

/// Lets another run take the move at once.
pub(super) async fn let_go(name: &str, m: &Move) {
    if let Ok(conn) = central(name) {
        let _ = conn
            .table(MOVES)
            .filter(col("token").eq(m.id.as_str()))
            .filter(col("run").eq(m.run.as_str()))
            .update(Values::new().set("beat_at", 0))
            .await;
    }
}

/// What `kept` is once the move is in `to`.
fn kept_in(m: &Move, to: MoveState) -> Kept {
    match to {
        MoveState::Done if !m.is_copy() => Kept::Old,
        MoveState::Returned => Kept::New,
        MoveState::Discarding | MoveState::Discarded => m.kept,
        _ => Kept::Nothing,
    }
}

fn step_values(m: &Move, to: MoveState) -> Values {
    let kept = kept_in(m, to);
    let mut values = Values::new()
        .set("state", to.as_str())
        .set("kept", kept.as_str())
        .set("active", (!to.has_ended()).then_some(1))
        .set("beat_at", now())
        .set("changed_at", now());
    if to == MoveState::Verified {
        values = m
            .new
            .write(values, NEW)
            .set("evidence", m.evidence.clone())
            .set("notes", m.notes.clone());
    }
    // The login of a database that is gone.
    let gone = match to {
        MoveState::Aborted => Some(NEW),
        MoveState::Discarded if m.kept == Kept::Old => Some(OLD),
        MoveState::Discarded => Some(NEW),
        _ => None,
    };
    if let Some(names) = gone {
        values = values
            .set(names[4], None::<String>)
            .set(names[5], None::<String>);
    }
    if to == MoveState::Aborted {
        values = values.set("old_password", None::<String>);
    }
    values
}

pub(super) async fn write_step(
    conn: &Connection,
    m: &Move,
    to: MoveState,
) -> laravel::Result<MoveResult> {
    let changed = conn
        .table(MOVES)
        .filter(col("token").eq(m.id.as_str()))
        .filter(col("run").eq(m.run.as_str()))
        .filter(col("state").eq(m.state.as_str()))
        .update(step_values(m, to))
        .await?;
    Ok(if changed == 1 {
        Ok(())
    } else {
        Err(MoveError::refused("another run has changed this move"))
    })
}

pub(super) fn entered(m: &mut Move, to: MoveState) {
    m.kept = kept_in(m, to);
    m.state = to;
}

pub(super) async fn step(name: &str, m: &mut Move, to: MoveState) -> MoveResult {
    if !m.state.may_become(to) {
        return Err(MoveError::refused(format!(
            "a move that is {} cannot become {to}",
            m.state
        )));
    }
    let conn = central(name)?;
    write_step(&conn, m, to).await.map_err(failed(WRITING))??;
    entered(m, to);
    Ok(())
}
