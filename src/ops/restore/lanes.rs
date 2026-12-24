//! Every way a server can read a statement with version comments in it.
//!
//! A server runs the text of `/*!NNNNN ... */` when its version is at least `NNNNN` and skips it
//! otherwise, so `CREATE TABLE /*!99999 tenant_a. */ other.t (a int)` creates `tenant_a.other` on
//! one server and `other.t` on another. `mysqldump` itself puts such comments inside statements
//! (`CREATE DATABASE /*!32312 IF NOT EXISTS*/ ...`), so they cannot be refused outright. Instead a
//! statement is checked once per reading, a [`Lane`]: a lane is a range of server versions, and it
//! splits in two at the first token of a comment that only part of the range runs. A name found in
//! any lane is reported, and a statement one lane refuses refuses the dump.

use super::stmt::{Names, Stmt};
use super::tok::{Refuse, Tok};

/// More readings of one statement than any `mysqldump` output has.
const MAX_LANES: usize = 64;
const MANY: Refuse = "a statement with too many different version comments";
/// The first version number that not every server family compares the same way.
const FAMILIES_DIFFER: u32 = 50_700;

/// How a server compares the number of a version comment with its own version.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    /// Not told apart yet: no number from [`FAMILIES_DIFFER`] on was read.
    Any,
    MySql,
    /// MySQL 5.7 and 8.0 before six digits were read: `100100` is version 10010.
    MySql57,
    /// Skips 50700 to 99999 whatever its version.
    MariaDb,
}

impl Family {
    /// The lowest server version that runs a comment with this number; `None` when none does.
    fn runs_from(self, version: u32) -> Option<u32> {
        match self {
            Self::MariaDb if (FAMILIES_DIFFER..=99_999).contains(&version) => None,
            Self::MySql57 if version > 99_999 => Some(version / 10),
            _ => Some(version),
        }
    }
}

/// The statement as the servers of one family with `from <= version < below` read it.
struct Lane {
    family: Family,
    from: u32,
    below: u32,
    stmt: Stmt,
}

/// The current statement in all its readings. The first lane runs every comment.
pub(super) struct Lanes(Vec<Lane>);

impl Lanes {
    pub(super) fn new() -> Self {
        Self(vec![Lane {
            family: Family::Any,
            from: 0,
            below: u32::MAX,
            stmt: Stmt::new(),
        }])
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.iter().all(|lane| lane.stmt.is_empty())
    }

    fn split_families(&mut self) {
        let mut forks = Vec::new();
        for lane in self.0.iter_mut().filter(|l| l.family == Family::Any) {
            lane.family = Family::MySql;
            forks.extend([Family::MySql57, Family::MariaDb].map(|family| Lane {
                family,
                from: lane.from,
                below: lane.below,
                stmt: lane.stmt.fork(),
            }));
        }
        self.0.append(&mut forks);
    }

    /// Reads one token of the version comment `comment` (see `Lexer::comment`) with the number
    /// `version`; both are 0 outside one.
    pub(super) fn push(
        &mut self,
        tok: &Tok,
        comment: u64,
        version: u32,
        names: &mut Names,
    ) -> Result<(), Refuse> {
        if version >= FAMILIES_DIFFER {
            self.split_families();
        }
        let mut forks = Vec::new();
        for lane in &mut self.0 {
            let runs_from = lane.family.runs_from(version);
            let Some(from) = runs_from.filter(|from| *from < lane.below) else {
                continue; // no server of this lane runs the comment
            };
            if from > lane.from {
                forks.push(Lane {
                    family: lane.family,
                    from: lane.from,
                    below: from,
                    stmt: lane.stmt.fork(),
                });
                lane.from = from;
            }
            lane.stmt.push(tok, comment, names)?;
        }
        self.0.append(&mut forks);
        (self.0.len() <= MAX_LANES).then_some(()).ok_or(MANY)
    }

    /// The statement ended: every reading must be a statement `mysqldump` writes, or empty.
    pub(super) fn finish(
        &self,
        in_block: bool,
        routines: bool,
        names: &mut Names,
    ) -> Result<(), Refuse> {
        self.0
            .iter()
            .try_for_each(|lane| lane.stmt.finish(in_block, routines, names))
    }
}
