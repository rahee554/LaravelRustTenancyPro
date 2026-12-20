//! One statement, token by token.
//!
//! Every token is checked as it arrives, so a statement of any length is covered, not just its
//! first bytes: each qualified name `db.table` is recorded, a quoted string followed by `.` is
//! refused, dynamic SQL and file access words are refused, and the values of an `INSERT` may hold
//! literals only. The first [`HEAD_CAP`] tokens are kept for the statement-kind check in
//! [`super::head`].

use super::head;
use super::tok::{Refuse, Tok};

const HEAD_CAP: usize = 4096;

/// Words that run SQL built at run time or touch server files.
const FORBIDDEN: [&str; 5] = ["prepare", "execute", "outfile", "dumpfile", "load_file"];

pub(super) fn add_name(names: &mut Vec<String>, name: String) {
    if !names.contains(&name) {
        names.push(name);
    }
}

enum Pend {
    None,
    Name {
        name: String,
        bare: bool,
        after_dot: bool,
    },
    Str,
}

pub(super) struct Stmt {
    head: Vec<Tok>,
    overflow: bool,
    pend: Pend,
    prev_dot: bool,
    in_values: bool,
    any: bool,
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
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        !self.any
    }

    /// `NEW.col` and `OLD.col` in a trigger are row references, not databases.
    fn row_alias(&self, name: &str) -> bool {
        let first_create = self.head.first().is_some_and(|t| t.is("create"));
        (name.eq_ignore_ascii_case("new") || name.eq_ignore_ascii_case("old"))
            && first_create
            && self.head.iter().take(40).any(|t| t.is("trigger"))
    }

    fn dot(&mut self, names: &mut Vec<String>) -> Result<(), Refuse> {
        match std::mem::replace(&mut self.pend, Pend::None) {
            Pend::Str => return Err("a quoted string followed by a dot"),
            Pend::Name {
                name,
                bare,
                after_dot: false,
            } if !(bare && self.row_alias(&name)) => add_name(names, name),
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
                bare: true,
                after_dot,
            },
            Tok::Quoted(q) => Pend::Name {
                name: q.clone(),
                bare: false,
                after_dot,
            },
            Tok::Str { .. } => Pend::Str,
            _ => Pend::None,
        };
        self.prev_dot = false;
    }

    pub(super) fn push(&mut self, tok: Tok, names: &mut Vec<String>) -> Result<(), Refuse> {
        self.any = true;
        if tok == Tok::Punct(b'.') {
            self.dot(names)?;
        } else {
            self.name_like(&tok);
        }
        if let Tok::Word(w) = &tok
            && FORBIDDEN.iter().any(|f| w.eq_ignore_ascii_case(f))
        {
            return Err("dynamic SQL or server file access");
        }
        if self.in_values && !literal(&tok) {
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
            self.head.push(tok);
        } else {
            self.overflow = true;
        }
        Ok(())
    }

    /// The statement ended: check its kind against what `mysqldump` writes.
    pub(super) fn finish(&self, in_block: bool, names: &mut Vec<String>) -> Result<(), Refuse> {
        head::check(&self.head, self.overflow, in_block, names)
    }
}
