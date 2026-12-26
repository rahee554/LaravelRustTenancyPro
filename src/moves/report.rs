//! What a move tells its caller. No login and no server address is in it.

use std::collections::BTreeMap;

use super::error::{MoveError, MoveResult};
use super::journal::{self, Move};
use super::state::{Kept, MoveState};
use super::work::{Plan, Work};
use crate::transfer::session::{Hold, Session};
use crate::transfer::verify::row_counts;

/// What a move would do.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MovePlan {
    /// The engine the tenant is on.
    pub from: String,
    /// The engine of the new database.
    pub to: String,
    /// The current database.
    pub old_database: String,
    /// Each table that is copied, with its rows.
    pub tables: Vec<(String, u64)>,
    /// What the operator should know: views that are not carried over, for example.
    pub notes: Vec<String>,
}

impl MovePlan {
    pub(super) fn of(plan: &Plan) -> Self {
        Self {
            from: plan.route.from.as_str().to_owned(),
            to: plan.route.to.as_str().to_owned(),
            old_database: plan.old.database.clone().unwrap_or_default(),
            tables: plan.tables.clone(),
            notes: plan.notes.clone(),
        }
    }

    /// Output lines for the console.
    pub fn lines(&self) -> Vec<String> {
        let rows: u64 = self.tables.iter().map(|(_, rows)| rows).sum();
        let mut out = vec![format!(
            "{} -> {}: {} tables, {rows} rows from the database {}.",
            self.from,
            self.to,
            self.tables.len(),
            self.old_database
        )];
        out.extend(
            self.tables
                .iter()
                .map(|(name, rows)| format!("  {name}: {rows}")),
        );
        out.extend(self.notes.iter().map(|note| format!("Note: {note}")));
        out.push(
            "Not checked before the move: free disk space on the new server, and whether the \
             tenant's migrations run there. Either stops the move with nothing changed."
                .to_owned(),
        );
        out
    }
}

/// One move, as the journal has it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MoveReport {
    /// The tenant that moved, or that the copy became.
    pub tenant: String,
    /// The tenant it was copied from.
    pub copied_from: Option<String>,
    /// How far it is.
    pub state: MoveState,
    /// The engine and the name of the database before the move.
    pub old: (String, String),
    /// The engine and the name of the new database.
    pub new: (String, String),
    /// Which other database is still there.
    pub kept: Kept,
    /// What the operator should know.
    pub notes: Vec<String>,
    /// Seconds since 1970.
    pub started_at: i64,
    /// Seconds since 1970 of the last switch.
    pub switched_at: Option<i64>,
}

impl MoveReport {
    pub(super) fn of(m: &Move) -> Self {
        let place = |place: &super::place::Place| {
            (
                place.engine.clone().unwrap_or_else(|| "default".to_owned()),
                place.database.clone().unwrap_or_default(),
            )
        };
        Self {
            tenant: m.tenant.clone(),
            copied_from: m.from_tenant.clone(),
            state: m.state,
            old: place(&m.old),
            new: place(&m.new),
            kept: m.kept,
            notes: m
                .notes
                .as_deref()
                .map(|notes| notes.lines().map(str::to_owned).collect())
                .unwrap_or_default(),
            started_at: m.started_at,
            switched_at: m.switched_at,
        }
    }

    /// Output lines for the console.
    pub fn lines(&self) -> Vec<String> {
        let id = &self.tenant;
        let (old, new) = (&self.old, &self.new);
        let what = match &self.copied_from {
            Some(from) => format!("Copy of tenant {from} as {id}"),
            None => format!("Move of tenant {id}"),
        };
        let mut out = vec![format!(
            "{what}: {} ({}) -> {} ({}), {}.",
            old.0, old.1, new.0, new.1, self.state
        )];
        out.push(match self.state {
            MoveState::Done if self.copied_from.is_some() => {
                format!("The new tenant is inactive. Activate it with `tenant:activate {id}`.")
            }
            MoveState::Done => format!(
                "The tenant is on the new database. The old one is kept: go back with \
                 `tenant:convert {id} --back`, or remove it with `tenant:discard-old {id}`."
            ),
            MoveState::Aborted => "Nothing of it is left.".to_owned(),
            MoveState::Returned => format!(
                "The tenant is on its old database. The new one is kept; remove it with \
                 `tenant:discard-old {id}`."
            ),
            MoveState::Discarded => "The other database was removed.".to_owned(),
            MoveState::Switched => {
                "The tenant is on the new database; run the command again to finish.".to_owned()
            }
            MoveState::BackSwitched => {
                "The tenant is on its old database; run --back again to finish.".to_owned()
            }
            MoveState::Returning => {
                "The tenant is on the new database; finish with --back or --abort.".to_owned()
            }
            MoveState::Discarding => {
                format!("Run `tenant:discard-old {id}` again to finish.")
            }
            _ => "The tenant is on its old database. Either a run is at work, or it ended early: \
                  run the command again, or use --abort."
                .to_owned(),
        });
        out.extend(self.notes.iter().map(|note| format!("Note: {note}")));
        out
    }
}

/// What going back would lose.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BackReport {
    /// Seconds since 1970 of the switch.
    pub since: i64,
    /// Tables whose row counts differ: the name, rows now, rows in the old database.
    pub differences: Vec<(String, u64, u64)>,
}

impl BackReport {
    /// Output lines for the console.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![format!(
            "Going back loses everything written since unix time {}, changes to existing rows too.",
            self.since
        )];
        if self.differences.is_empty() {
            out.push("Every table has as many rows as the old database.".to_owned());
        }
        out.extend(self.differences.iter().map(|(table, now, then)| {
            format!("  {table}: {now} rows now, {then} in the old database")
        }));
        out
    }
}

fn differences(
    now: &BTreeMap<String, u64>,
    then: &BTreeMap<String, u64>,
) -> Vec<(String, u64, u64)> {
    let mut names: Vec<&String> = now.keys().chain(then.keys()).collect();
    names.sort();
    names.dedup();
    let rows = |of: &BTreeMap<String, u64>, name: &String| of.get(name).copied().unwrap_or(0);
    names
        .into_iter()
        .map(|name| (name.clone(), rows(now, name), rows(then, name)))
        .filter(|(_, now, then)| now != then)
        .collect()
}

pub(super) async fn what_back_loses(work: &Work<'_>) -> MoveResult<BackReport> {
    let nothing =
        || MoveError::refused("the tenant has no finished move with its old database kept");
    let m = journal::latest(&work.central, &work.tenant)
        .await?
        .ok_or_else(nothing)?;
    let possible = match m.state {
        MoveState::Done => m.kept == Kept::Old,
        MoveState::Switched | MoveState::Returning => !m.is_copy(),
        _ => false,
    };
    if !possible {
        return Err(nothing());
    }
    let mut counts = Vec::new();
    for place in [&m.new, &m.old] {
        let (engine, config) = work.places.as_reader(&work.tenant, place)?;
        let mut session = Session::source(engine, config, Hold::Snapshot, &[]).await?;
        let rows = row_counts(&mut session).await;
        session.close().await;
        counts.push(rows?);
    }
    Ok(BackReport {
        since: m.switched_at.unwrap_or(m.started_at),
        differences: differences(&counts[0], &counts[1]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moves::place::Place;

    #[test]
    fn a_report_holds_no_login_and_no_server() {
        let place = Place {
            engine: Some("mysql".into()),
            database: Some("tenant_a".into()),
            host: Some("db.internal".into()),
            username: Some("someone".into()),
            password: Some("hunter2".into()),
            ..Place::default()
        };
        for state in MoveState::ALL {
            let m = Move {
                tenant: "a".into(),
                state,
                old: place.clone(),
                new: place.clone(),
                ..Move::default()
            };
            let report = MoveReport::of(&m);
            let text = format!("{}{report:?}{m:?}", report.lines().join("\n"));
            for hidden in ["hunter2", "someone", "db.internal"] {
                assert!(!text.contains(hidden), "{text}");
            }
        }
    }

    #[test]
    fn going_back_names_every_table_that_differs() {
        let map = |rows: &[(&str, u64)]| -> BTreeMap<String, u64> {
            rows.iter().map(|(n, r)| ((*n).to_owned(), *r)).collect()
        };
        let found = differences(
            &map(&[("a", 2), ("b", 1), ("d", 3)]),
            &map(&[("a", 2), ("b", 4), ("c", 1)]),
        );
        assert_eq!(
            found,
            [("b".into(), 1, 4), ("c".into(), 0, 1), ("d".into(), 3, 0)]
        );
    }
}
