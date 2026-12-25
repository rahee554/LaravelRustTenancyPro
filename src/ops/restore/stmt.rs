//! One statement, token by token, in one of its readings (see [`super::lanes`]).
//!
//! Every token is checked as it arrives, so a statement of any length is covered, not just its
//! first bytes: each qualified name `db.table` is recorded, a quoted string followed by `.` is
//! refused, dynamic SQL and file access words are refused, the values of an `INSERT` may hold
//! literals only, and the text of a `CREATE` is checked by [`super::body`]. The first [`HEAD_CAP`]
//! tokens are kept for the statement-kind check in [`super::head`].
//!
//! A `CREATE` statement may not name a user variable (`@x`, `@@x`) anywhere outside a string or
//! comment, except for the `@` of `DEFINER = user@host` before the object kind. A trigger that
//! fires on a restored `INSERT` runs in the restore session, so `SET @saved_sql_mode =
//! 'ANSI_QUOTES'` in its body would feed the later `SET sql_mode = @saved_sql_mode` that
//! `mysqldump` writes and make the server read quotes differently from this scanner. With that
//! closed, a saved variable can only be written by `SET @saved = @@same_setting` (see
//! [`super::set_stmt`]).

use super::body::Body;
use super::head::{self, Cur};
use super::row_alias::RowAlias;
use super::tok::{Refuse, Tok};
use crate::identity::MARK_TABLE;

const HEAD_CAP: usize = 4096;

/// Words that run SQL built at run time or touch server files.
const FORBIDDEN: [&str; 5] = ["prepare", "execute", "outfile", "dumpfile", "load_file"];

const USER_VAR: Refuse = "a user or system variable (`@x`, `@@x`) in a CREATE statement or body";

/// It would replace what says that a restore is not finished, or whose the database is.
const MARK: Refuse = "the table `tenancy_identity`, which says whose a database is and is no part of \
     its data; leave it out of the dump (`mysqldump --ignore-table=<database>.tenancy_identity`)";

pub(super) fn add_name(names: &mut Vec<String>, name: String) {
    if !names.contains(&name) {
        names.push(name);
    }
}

/// The database names a scan collects.
#[derive(Default)]
pub(super) struct Names {
    /// Every database the dump names anywhere, in order of first appearance.
    pub(super) all: Vec<String>,
    /// The ones `USE` and `CREATE DATABASE` switch to or create: statements that act on that
    /// database whatever the connection's default is.
    pub(super) switches: Vec<String>,
}

impl Names {
    pub(super) fn switch(&mut self, name: String) {
        add_name(&mut self.switches, name.clone());
        add_name(&mut self.all, name);
    }
}

#[derive(Clone)]
enum Pend {
    None,
    Name { name: String, after_dot: bool },
    Str,
}

pub(super) struct Stmt {
    head: Vec<Tok>,
    overflow: bool,
    pend: Pend,
    prev_dot: bool,
    in_values: bool,
    any: bool,
    body: Body,
    /// Set from the word `TRIGGER` of a `CREATE TRIGGER` on.
    trigger: Option<RowAlias>,
}

/// A literal an `INSERT ... VALUES` row may hold.
fn literal(tok: &Tok) -> bool {
    match tok {
        Tok::Word(w) => {
            w.starts_with(|c: char| c.is_ascii_digit() || c == '_')
                || ["null", "true", "false", "x", "b", "n"]
                    .iter()
                    .any(|k| w.eq_ignore_ascii_case(k))
        }
        Tok::Str { .. } => true,
        Tok::Punct(p) => b"(),-+.".contains(p),
        Tok::Quoted(_) => false,
    }
}

impl Stmt {
    pub(super) fn new() -> Self {
        Self {
            head: Vec::new(),
            overflow: false,
            pend: Pend::None,
            prev_dot: false,
            in_values: false,
            any: false,
            body: Body::new(),
            trigger: None,
        }
    }

    /// A copy for a reading that goes on without the version comment that starts now. A trigger body
    /// split by such a comment has no row references any more; one being read is settled by `self`,
    /// which reads the comment.
    pub(super) fn fork(&self) -> Self {
        Self {
            head: self.head.clone(),
            pend: self.pend.clone(),
            body: self.body.clone(),
            trigger: self.trigger.as_ref().map(|_| RowAlias::new(u64::MAX)),
            ..*self
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        !self.any
    }

    /// Tells `NEW.col` and `OLD.col` in a trigger body, which are row references, from databases.
    /// Only the object kind makes a trigger (`CREATE`, its modifiers, then `TRIGGER`), not the word
    /// anywhere in the statement. See [`super::row_alias`].
    fn row_alias(&mut self, tok: &Tok, comment: u64, names: &mut Names) {
        if let Some(trigger) = &mut self.trigger {
            if let Some(database) = trigger.step(tok, comment) {
                add_name(&mut names.all, database);
            }
        } else if tok.is("trigger") {
            let mut c = Cur::new(&self.head);
            if c.kw("create") && c.modifiers() && c.done() {
                self.trigger = Some(RowAlias::new(comment));
            }
        }
    }

    fn dot(&mut self, names: &mut Names) -> Result<(), Refuse> {
        match std::mem::replace(&mut self.pend, Pend::None) {
            Pend::Str => return Err("a quoted string followed by a dot"),
            Pend::Name {
                name,
                after_dot: false,
            } if !self.trigger.as_ref().is_some_and(RowAlias::at_dot) => {
                add_name(&mut names.all, name);
            }
            _ => {}
        }
        self.prev_dot = true;
        Ok(())
    }

    fn name_like(&mut self, tok: &Tok) {
        let after_dot = self.prev_dot;
        self.pend = match tok {
            Tok::Word(w) if !w.bytes().all(|b| b.is_ascii_digit()) => Pend::Name {
                name: w.clone(),
                after_dot,
            },
            Tok::Quoted(q) => Pend::Name {
                name: q.clone(),
                after_dot,
            },
            Tok::Str { .. } => Pend::Str,
            _ => Pend::None,
        };
        self.prev_dot = false;
    }

    /// True when an `@` arriving now is the one in `DEFINER = user@host`: everything before
    /// `DEFINER` is `CREATE` and its modifiers, so the object kind and its body have not started.
    fn definer_at(&self) -> bool {
        let n = self.head.len();
        if !(4..HEAD_CAP).contains(&n) {
            return false;
        }
        let user = matches!(
            self.head[n - 1],
            Tok::Word(_) | Tok::Quoted(_) | Tok::Str { .. }
        );
        let mut c = Cur::new(&self.head[..n - 3]);
        user && self.head[n - 3].is("definer")
            && self.head[n - 2] == Tok::Punct(b'=')
            && c.kw("create")
            && c.modifiers()
            && c.done()
    }

    /// Reads one token; `comment` is [`super::lex::Lexer::comment`] for it.
    pub(super) fn push(
        &mut self,
        tok: &Tok,
        comment: u64,
        names: &mut Names,
    ) -> Result<(), Refuse> {
        self.any = true;
        self.row_alias(tok, comment, names);
        let create = self.head.first().is_some_and(|t| t.is("create"));
        if create && *tok == Tok::Punct(b'@') && !self.definer_at() {
            return Err(USER_VAR);
        }
        if *tok == Tok::Punct(b'.') {
            self.dot(names)?;
        } else {
            self.name_like(tok);
        }
        // A function can also be called by its quoted name; the other words are keywords.
        let load_file =
            matches!(tok, Tok::Quoted(q) if q.trim_end().eq_ignore_ascii_case("load_file"));
        if load_file || FORBIDDEN.iter().any(|f| tok.is(f)) {
            return Err("dynamic SQL or server file access");
        }
        if matches!(tok, Tok::Word(w) | Tok::Quoted(w) if w.eq_ignore_ascii_case(MARK_TABLE)) {
            return Err(MARK);
        }
        self.body.step(&self.head, tok)?;
        if self.in_values && !literal(tok) {
            return Err("INSERT values that are not plain literals");
        }
        let insert = self
            .head
            .first()
            .is_some_and(|t| t.is("insert") || t.is("replace"));
        if insert && !self.in_values && tok.is("values") {
            self.in_values = true;
        }
        if self.head.len() < HEAD_CAP {
            self.head.push(tok.clone());
        } else {
            self.overflow = true;
        }
        Ok(())
    }

    /// The statement ended: check its kind against what `mysqldump` writes.
    pub(super) fn finish(
        &self,
        in_block: bool,
        routines: bool,
        names: &mut Names,
    ) -> Result<(), Refuse> {
        head::check(&self.head, self.overflow, in_block, routines, names)
    }
}
