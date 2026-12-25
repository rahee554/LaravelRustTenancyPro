//! Deny by default: a statement is accepted only if it has a shape `mysqldump` writes.
//!
//! Accepted: `SET` (see [`super::set_stmt`]), `USE`, `CREATE DATABASE`, `DROP` and `CREATE` of
//! tables and views, `INSERT`/`REPLACE ... VALUES`, `LOCK`/`UNLOCK TABLES` and
//! `ALTER TABLE ... DISABLE|ENABLE KEYS`. `DROP` and `CREATE` of triggers, procedures, functions
//! and events only with the restore's `--allow-routines` opt-in (owner decision Q-0008, 1A):
//! `tenant:backup` does not write them unless the same opt-in is configured. Everything else (`GRANT`, `CALL`, `SELECT`, `DROP
//! DATABASE`, `RENAME`, `LOAD DATA`, `CONNECT`, `SOURCE`, ...) is refused. Names in qualified
//! references are recorded by [`super::stmt`]; this module records the database in `USE` and
//! `CREATE DATABASE`.

use super::set_stmt;
use super::stmt::Names;
use super::tok::{Refuse, Tok};

const UNREADABLE: Refuse = "a statement that mysqldump does not write";

/// A cursor over a statement's tokens.
pub(super) struct Cur<'a> {
    t: &'a [Tok],
    i: usize,
}

impl<'a> Cur<'a> {
    pub(super) fn new(t: &'a [Tok]) -> Self {
        Self { t, i: 0 }
    }

    pub(super) fn peek(&self) -> Option<&'a Tok> {
        self.t.get(self.i)
    }

    pub(super) fn kw(&mut self, word: &str) -> bool {
        let hit = self.peek().is_some_and(|t| t.is(word));
        self.i += usize::from(hit);
        hit
    }

    pub(super) fn punct(&mut self, p: u8) -> bool {
        let hit = self.peek() == Some(&Tok::Punct(p));
        self.i += usize::from(hit);
        hit
    }

    /// A bare or quoted identifier.
    pub(super) fn name(&mut self) -> Option<String> {
        let name = match self.peek()? {
            Tok::Word(w) | Tok::Quoted(w) => w.clone(),
            _ => return None,
        };
        self.i += 1;
        Some(name)
    }

    pub(super) fn skip(&mut self) {
        self.i += 1;
    }

    pub(super) fn done(&self) -> bool {
        self.i == self.t.len()
    }

    /// `name` or `db.name`.
    fn table_ref(&mut self) -> bool {
        self.name().is_some() && (!self.punct(b'.') || self.name().is_some())
    }

    fn if_exists(&mut self) -> bool {
        let at = self.i;
        if self.kw("if") && self.kw("exists") {
            return true;
        }
        self.i = at;
        false
    }

    fn if_not_exists(&mut self) {
        let at = self.i;
        if !(self.kw("if") && self.kw("not") && self.kw("exists")) {
            self.i = at;
        }
    }

    /// `'user'@'host'`, `user`, or `CURRENT_USER[()]` after `DEFINER=`.
    fn definer(&mut self) -> bool {
        if self.kw("current_user") {
            if self.punct(b'(') {
                return self.punct(b')');
            }
            return true;
        }
        let part = |c: &mut Self| match c.peek() {
            Some(Tok::Word(_) | Tok::Quoted(_) | Tok::Str { .. }) => {
                c.i += 1;
                true
            }
            _ => false,
        };
        part(self) && (!self.punct(b'@') || part(self))
    }

    /// `ALGORITHM=x`, `DEFINER=x`, `SQL SECURITY x` and `OR REPLACE` before the object kind.
    pub(super) fn modifiers(&mut self) -> bool {
        loop {
            let ok = if self.kw("or") {
                self.kw("replace")
            } else if self.kw("algorithm") {
                self.punct(b'=') && self.name().is_some()
            } else if self.kw("definer") {
                self.punct(b'=') && self.definer()
            } else if self.kw("sql") {
                self.kw("security") && self.name().is_some()
            } else {
                return true;
            };
            if !ok {
                return false;
            }
        }
    }
}

pub(super) const ROUTINES: [&str; 4] = ["trigger", "procedure", "function", "event"];

/// Why a routine, trigger or event is refused when the restore did not opt in.
pub(super) const ROUTINE: Refuse =
    "a stored routine, trigger or event (refused unless restore runs with --allow-routines)";

/// `Ok` when routines are allowed, else [`ROUTINE`].
fn routine_allowed(routines: bool) -> Result<(), Refuse> {
    routines.then_some(()).ok_or(ROUTINE)
}

fn create(c: &mut Cur, routines: bool, names: &mut Names) -> Result<(), Refuse> {
    if c.kw("database") || c.kw("schema") {
        c.if_not_exists();
        let name = c.name().ok_or("a database name that cannot be read")?;
        names.switch(name);
        return Ok(()); // the rest is character set and collation options
    }
    if !c.modifiers() {
        return Err(UNREADABLE);
    }
    if c.kw("table") {
        c.if_not_exists();
        return c.table_ref().then_some(()).ok_or(UNREADABLE);
    }
    if c.kw("view") {
        return Ok(());
    }
    if ROUTINES.iter().any(|k| c.kw(k)) {
        return routine_allowed(routines);
    }
    Err(UNREADABLE)
}

/// Between `DELIMITER ;;` and `DELIMITER ;`: the `CREATE`, and around that of an event the `SET`
/// statements that `mysqldump` writes there.
fn routine_only(c: &mut Cur, routines: bool) -> Result<(), Refuse> {
    routine_allowed(routines)?;
    if c.kw("set") {
        return set_stmt::check(&c.t[c.i..]);
    }
    let ok = c.kw("create") && c.modifiers() && ROUTINES.iter().any(|k| c.kw(k));
    ok.then_some(())
        .ok_or("a statement in a routine block that is not CREATE of a routine or SET")
}

fn drop_stmt(c: &mut Cur, routines: bool) -> Result<(), Refuse> {
    if ROUTINES.iter().any(|k| c.kw(k)) {
        routine_allowed(routines)?;
    } else if !(c.kw("table") || c.kw("view")) {
        return Err(UNREADABLE);
    }
    c.if_exists();
    (c.table_ref() && c.done()).then_some(()).ok_or(UNREADABLE)
}

fn lock(c: &mut Cur) -> Result<(), Refuse> {
    let mut ok = c.kw("tables");
    while ok {
        ok = c.table_ref() && (c.kw("write") || c.kw("read"));
        if !ok || !c.punct(b',') {
            break;
        }
    }
    (ok && c.done()).then_some(()).ok_or(UNREADABLE)
}

fn insert(c: &mut Cur) -> Result<(), Refuse> {
    c.kw("ignore");
    let mut ok = c.kw("into") && c.table_ref();
    if ok && c.punct(b'(') {
        while let Some(t) = c.peek() {
            ok &= matches!(t, Tok::Word(_) | Tok::Quoted(_) | Tok::Punct(b',' | b')'));
            c.i += 1;
            if t == &Tok::Punct(b')') {
                break;
            }
        }
    }
    (ok && c.kw("values")).then_some(()).ok_or(UNREADABLE)
}

/// Accepts or refuses one finished statement. `routines` is the restore's `--allow-routines`:
/// without it `CREATE` and `DROP` of a trigger, procedure, function or event are refused.
pub(super) fn check(
    head: &[Tok],
    overflow: bool,
    in_block: bool,
    routines: bool,
    names: &mut Names,
) -> Result<(), Refuse> {
    let Some(Tok::Word(first)) = head.first() else {
        return if head.is_empty() {
            Ok(())
        } else {
            Err(UNREADABLE)
        };
    };
    let mut c = Cur::new(head);
    c.i = 1;
    if in_block {
        c.i = 0;
        return routine_only(&mut c, routines);
    }
    let first = first.to_ascii_lowercase();
    let long_ok = matches!(first.as_str(), "create" | "insert" | "replace");
    if overflow && !long_ok {
        return Err("a statement that is too long to read");
    }
    match first.as_str() {
        "set" => set_stmt::check(&head[1..]),
        "use" => {
            let name = c.name().filter(|_| c.done());
            name.map(|n| names.switch(n)).ok_or(UNREADABLE)
        }
        "create" => create(&mut c, routines, names),
        "drop" => drop_stmt(&mut c, routines),
        "lock" => lock(&mut c),
        "unlock" => (c.kw("tables") && c.done()).then_some(()).ok_or(UNREADABLE),
        "insert" | "replace" => insert(&mut c),
        "alter" => {
            let ok = c.kw("table")
                && c.table_ref()
                && (c.kw("disable") || c.kw("enable"))
                && c.kw("keys")
                && c.done();
            ok.then_some(()).ok_or(UNREADABLE)
        }
        _ => Err(UNREADABLE),
    }
}
