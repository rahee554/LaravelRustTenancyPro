//! What the text after `CREATE <kind>` may not hold. It is not parsed, so this is a deny list; the
//! kinds themselves are allowed or refused in [`super::head`].
//!
//! Every `CREATE` but `CREATE DATABASE`: words that act on users, files, the server or other
//! databases. Routine, trigger and event bodies are refused outright unless the restore opts in
//! (`--allow-routines`, see [`super::head::ROUTINE`]); the list is the second line for views and for
//! that opt-in.
//!
//! Routines, triggers and events: `SET` of `sql_mode` or of a character set. The client sends
//! everything up to `;;` at once with multi-statements on, so in `CREATE PROCEDURE p() SELECT 1; SET
//! sql_mode = 'ANSI_QUOTES' ;;` the `SET` runs in the restore session and changes how the server
//! reads the quotes of the rest of the dump.
//!
//! Tables: clauses that read or write outside the tenant's database (`CONNECTION`, `DATA
//! DIRECTORY`, a storage engine that opens files or other servers) and `CREATE TABLE ... SELECT`.

use super::head::{Cur, ROUTINES};
use super::tok::{Refuse, Tok};

const DENIED: [&str; 26] = [
    "grant",
    "revoke",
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
    "persist_only",
    "soname",
    "reset",
    "restart",
    "clone",
    "binlog",
    "import",
    "slave",
    "slaves",
    "replica",
    "replicas",
    "group_replication",
    "outfile",
];
/// One of [`VERBS`] followed by one of these reaches beyond the tenant's tables (`CREATE OR REPLACE
/// DATABASE` drops the old one, `DROP UNDO TABLESPACE`).
const OBJECTS: [&str; 10] = [
    "database",
    "schema",
    "user",
    "role",
    "server",
    "tablespace",
    "logfile",
    "instance",
    "master",
    "replication",
];
/// `CHANGE` is for `CHANGE MASTER|REPLICATION SOURCE`.
const VERBS: [&str; 7] = [
    "create", "drop", "alter", "rename", "replace", "undo", "change",
];
/// `SET NAMES`, `SET CHARACTER SET`, `SET CHAR SET` and `SET CHARSET`.
const CHARSET_WORDS: [&str; 4] = ["names", "character", "char", "charset"];
const TABLE_DENIED: [&str; 3] = ["select", "connection", "directory"];
/// Engines that keep a table's rows in the server's own files or memory.
const ENGINES: [&str; 11] = [
    "innodb",
    "myisam",
    "aria",
    "memory",
    "heap",
    "archive",
    "csv",
    "blackhole",
    "rocksdb",
    "ndb",
    "ndbcluster",
];

const BODY: Refuse = "a statement body that creates or drops databases or users, or changes grants";
const SESSION: Refuse =
    "a routine, trigger or event body that sets sql_mode or a character set, or a name read as one";
const TABLE: Refuse =
    "a CREATE TABLE with SELECT, CONNECTION, a DIRECTORY or an engine that leaves the database";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Unknown,
    Table,
    Routine,
}

/// Follows one `CREATE` statement token by token.
#[derive(Clone)]
pub(super) struct Body {
    kind: Kind,
    /// The previous token, lower case; a punctuation mark as itself, a string as `'`.
    prev: String,
    /// After the word `SET`, up to the next `;`.
    in_set: bool,
    /// After the word `ENGINE`, up to its name.
    in_engine: bool,
}

impl Body {
    pub(super) fn new() -> Self {
        Self {
            kind: Kind::Unknown,
            prev: String::new(),
            in_set: false,
            in_engine: false,
        }
    }

    /// Checks `tok`; `head` holds the tokens before it.
    pub(super) fn step(&mut self, head: &[Tok], tok: &Tok) -> Result<(), Refuse> {
        if !head.first().is_some_and(|t| t.is("create")) {
            return self.remember(tok);
        }
        match self.kind {
            Kind::Unknown => self.kind_of(head, tok),
            Kind::Table => self.table(tok)?,
            Kind::Routine => self.session(tok)?,
        }
        self.denied(head, tok)?;
        self.remember(tok)
    }

    fn remember(&mut self, tok: &Tok) -> Result<(), Refuse> {
        self.prev = match tok {
            Tok::Word(w) => w.to_ascii_lowercase(),
            Tok::Punct(p) => char::from(*p).to_string(),
            Tok::Quoted(_) => "`".to_owned(),
            Tok::Str { .. } => "'".to_owned(),
        };
        Ok(())
    }

    fn kind_of(&mut self, head: &[Tok], tok: &Tok) {
        let routine = ROUTINES.iter().any(|k| tok.is(k));
        let mut c = Cur::new(head);
        if (routine || tok.is("table")) && c.kw("create") && c.modifiers() && c.done() {
            self.kind = if routine { Kind::Routine } else { Kind::Table };
        }
    }

    /// `CREATE EVENT ... DO DROP DATABASE other` must not get through just because it names no dot.
    fn denied(&self, head: &[Tok], tok: &Tok) -> Result<(), Refuse> {
        let database = |t: &Tok| t.is("database") || t.is("schema");
        if head.get(1).map_or(database(tok), database) {
            return Ok(());
        }
        let word = |list: &[&str]| list.iter().any(|w| tok.is(w));
        let object = word(&OBJECTS) && VERBS.contains(&self.prev.as_str());
        // `USE INDEX (...)` is a hint, which `mysqldump` writes for a view.
        let switch = self.prev == "use" && !word(&["index", "key"]);
        let role = self.prev == "default" && tok.is("role");
        if word(&DENIED) || object || switch || role {
            return Err(BODY);
        }
        Ok(())
    }

    fn session(&mut self, tok: &Tok) -> Result<(), Refuse> {
        if *tok == Tok::Punct(b';') {
            self.in_set = false;
        }
        self.engine(tok).map_err(|_| BODY)?;
        let (Tok::Word(name) | Tok::Quoted(name)) = tok else {
            return Ok(());
        };
        // The server compares variable names with a collation that ignores trailing spaces.
        let lower = name.trim_end().to_ascii_lowercase();
        let variable = lower == "sql_mode"
            || lower.starts_with("character_set_")
            || lower.starts_with("collation_");
        let target = self.in_set && matches!(self.prev.as_str(), "set" | "," | "session" | "local");
        let charset = CHARSET_WORDS.iter().any(|w| tok.is(w));
        // That collation also ignores accents: `sql_modé` in backticks is `sql_mode`.
        if variable || (target && (charset || !name.is_ascii())) {
            return Err(SESSION);
        }
        self.in_set |= tok.is("set");
        Ok(())
    }

    fn table(&mut self, tok: &Tok) -> Result<(), Refuse> {
        if TABLE_DENIED.iter().any(|w| tok.is(w)) {
            return Err(TABLE);
        }
        self.engine(tok)
    }

    /// The name after `ENGINE [=]` must be on the list; an escaped one (`'f\ederated'`) is not.
    fn engine(&mut self, tok: &Tok) -> Result<(), Refuse> {
        if self.in_engine && *tok != Tok::Punct(b'=') {
            self.in_engine = false;
            let (Tok::Word(name) | Tok::Quoted(name) | Tok::Str { text: name, .. }) = tok else {
                return Err(TABLE);
            };
            if !ENGINES.iter().any(|e| name.eq_ignore_ascii_case(e)) {
                return Err(TABLE);
            }
        }
        self.in_engine |= tok.is("engine");
        Ok(())
    }
}
