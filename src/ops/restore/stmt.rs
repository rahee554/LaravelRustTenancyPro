//! One statement, token by token.
//!
//! Every token is checked as it arrives, so a statement of any length is covered, not just its
//! first bytes: each qualified name `db.table` is recorded, a quoted string followed by `.` is
//! refused, dynamic SQL and file access words are refused, and the values of an `INSERT` may hold
//! literals only. The first [`HEAD_CAP`] tokens are kept for the statement-kind check in
//! [`super::head`].
//!
//! A `CREATE` statement may not name a user variable (`@x`, `@@x`) anywhere outside a string or
//! comment, except for the `@` of `DEFINER = user@host` before the object kind. A trigger that
//! fires on a restored `INSERT` runs in the restore session, so `SET @saved_sql_mode =
//! 'ANSI_QUOTES'` in its body would feed the later `SET sql_mode = @saved_sql_mode` that
//! `mysqldump` writes and make the server read quotes differently from this scanner. With that
//! closed, a saved variable can only be written by `SET @saved = @@same_setting` (see
//! [`super::set_stmt`]).

use super::head::{self, Cur};
use super::tok::{Refuse, Tok};

const HEAD_CAP: usize = 4096;

/// Words that run SQL built at run time or touch server files.
const FORBIDDEN: [&str; 5] = ["prepare", "execute", "outfile", "dumpfile", "load_file"];

/// Words that have no place in a view, routine, trigger or event body a dump carries: they act on
/// users, files, the server or other databases, and the body is otherwise not parsed. Routine,
/// trigger and event bodies are refused outright unless the restore opts in (`--allow-routines`,
/// see [`super::head::ROUTINE`]); this list is the second line for views and for that opt-in.
const BODY_DENIED: [&str; 14] = [
    "grant",
    "revoke",
    "use",
    "shutdown",
    "kill",
    "load",
    "flush",
    "purge",
    "install",
    "uninstall",
    "global",
    "persist",
    "rename",
    "password",
];
/// `CREATE|DROP|ALTER` followed by one of these reaches beyond the tenant's tables.
const BODY_OBJECTS: [&str; 7] = [
    "database",
    "schema",
    "user",
    "role",
    "server",
    "tablespace",
    "logfile",
];
const BODY: Refuse = "a statement body that creates or drops databases or users, or changes grants";
const USER_VAR: Refuse = "a user or system variable (`@x`, `@@x`) in a CREATE statement or body";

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
    /// The word right before the current token, when the previous token was a bare word.
    prev: Option<String>,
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
            prev: None,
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

    fn dot(&mut self, names: &mut Names) -> Result<(), Refuse> {
        match std::mem::replace(&mut self.pend, Pend::None) {
            Pend::Str => return Err("a quoted string followed by a dot"),
            Pend::Name {
                name,
                bare,
                after_dot: false,
            } if !(bare && self.row_alias(&name)) => add_name(&mut names.all, name),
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

    /// Inside a `CREATE` statement, refuses the words in [`BODY_DENIED`] and the pairs in
    /// [`BODY_OBJECTS`]. A routine, trigger or event body runs later with the tenant's rights, so
    /// `CREATE EVENT ... DO DROP DATABASE other` must not get through just because it names no dot.
    fn check_body(&mut self, tok: &Tok) -> Result<(), Refuse> {
        let prev = self.prev.take();
        let Tok::Word(w) = tok else { return Ok(()) };
        let lower = w.to_ascii_lowercase();
        let database_stmt = self.head.get(1).map_or(
            self.head.len() == 1 && ["database", "schema"].contains(&lower.as_str()),
            |t| t.is("database") || t.is("schema"),
        );
        if self.head.first().is_some_and(|t| t.is("create")) && !database_stmt {
            let object = BODY_OBJECTS.contains(&lower.as_str());
            let verb = prev
                .as_deref()
                .is_some_and(|p| matches!(p, "create" | "drop" | "alter" | "rename"));
            if BODY_DENIED.contains(&lower.as_str()) || (object && verb) {
                return Err(BODY);
            }
        }
        self.prev = Some(lower);
        Ok(())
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

    pub(super) fn push(&mut self, tok: Tok, names: &mut Names) -> Result<(), Refuse> {
        self.any = true;
        let create = self.head.first().is_some_and(|t| t.is("create"));
        if create && tok == Tok::Punct(b'@') && !self.definer_at() {
            return Err(USER_VAR);
        }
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
        self.check_body(&tok)?;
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
    pub(super) fn finish(
        &self,
        in_block: bool,
        routines: bool,
        names: &mut Names,
    ) -> Result<(), Refuse> {
        head::check(&self.head, self.overflow, in_block, routines, names)
    }
}
