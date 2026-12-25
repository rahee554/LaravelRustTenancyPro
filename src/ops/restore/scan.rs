//! Reads a dump through [`Lexer`] and [`Lanes`] and reports the databases it names, whether it ends
//! with the `-- Dump completed` line `mysqldump` writes last, or why it cannot be read.
//!
//! The scan is deny by default: the first statement that is not a shape `mysqldump` writes
//! refuses the whole dump. See [`super::head`] and [`super::set_stmt`].

use std::io::Read;

use super::BackupError;
use super::head::ROUTINE;
use super::lanes::Lanes;
use super::lex::Lexer;
use super::stmt::{Names, add_name};
use super::tok::{Event, Refuse};

const CHUNK: usize = 64 * 1024;
const TRAILER: &str = "Dump completed";

/// What a readable dump holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpScan {
    /// Every database the dump names, in order of first appearance.
    pub names: Vec<String>,
    /// The databases `USE` and `CREATE DATABASE` name: the ones the dump acts on directly.
    /// Always a subset of `names`. `--force` cannot permit a foreign one.
    pub switches: Vec<String>,
    /// The databases SQL statements name: qualified names (`db.table`), `USE` and `CREATE
    /// DATABASE`, in order of first appearance. Names that appear only in `-- Database:` header
    /// comments are not here. Always a subset of `names`. `--force` cannot permit a foreign one.
    pub references: Vec<String>,
    /// The dump ends with `mysqldump`'s completion line, so it is not a partial file.
    pub complete: bool,
}

struct Scanner {
    lexer: Lexer,
    stmt: Lanes,
    in_block: bool,
    /// The restore's `--allow-routines`: accept routine, trigger and event definitions.
    routines: bool,
    /// Names from SQL statements only (qualified names, `USE`, `CREATE DATABASE`).
    names: Names,
    /// Every name, header comments included, in order of first appearance.
    all: Vec<String>,
    /// How many of `names.all` are already in `all`.
    merged: usize,
    trailer: bool,
    events: Vec<Event>,
}

/// The name after `Database:` in a header comment, bare or backtick quoted.
fn header_name(comment: &str) -> Option<String> {
    let (_, after) = comment.split_once("Database:")?;
    let after = after.trim_start();
    if let Some(quoted) = after.strip_prefix('`') {
        return quoted.split_once('`').map(|(name, _)| name.to_owned());
    }
    let end = after
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$' || !c.is_ascii()))
        .unwrap_or(after.len());
    (end > 0).then(|| after[..end].to_owned())
}

impl Scanner {
    fn new(routines: bool) -> Self {
        Self {
            lexer: Lexer::new(),
            stmt: Lanes::new(),
            in_block: false,
            routines,
            names: Names::default(),
            all: Vec::new(),
            merged: 0,
            trailer: false,
            events: Vec::new(),
        }
    }

    /// Copies the statement names found since the last call into `all`, keeping the order of
    /// first appearance across headers and statements.
    fn merge(&mut self) {
        for name in &self.names.all[self.merged..] {
            add_name(&mut self.all, name.clone());
        }
        self.merged = self.names.all.len();
    }

    fn drain(&mut self) -> Result<(), Refuse> {
        for event in std::mem::take(&mut self.events) {
            match event {
                Event::Comment(text) => {
                    self.trailer = text.trim_start().starts_with(TRAILER);
                    if let Some(name) = header_name(&text) {
                        add_name(&mut self.all, name);
                    }
                }
                Event::Tok(tok) => {
                    self.trailer = false;
                    let (comment, version) = (self.lexer.comment(), self.lexer.version());
                    self.stmt.push(&tok, comment, version, &mut self.names)?;
                    self.merge();
                }
                Event::End => {
                    self.trailer = false;
                    let stmt = std::mem::replace(&mut self.stmt, Lanes::new());
                    stmt.finish(self.in_block, self.routines, &mut self.names)?;
                    self.merge();
                }
                // `DELIMITER ;;` only ever wraps a routine, trigger or event.
                Event::Block(true) if !self.routines => return Err(ROUTINE),
                Event::Block(enter) => {
                    self.trailer = false;
                    self.in_block = enter;
                }
            }
        }
        Ok(())
    }

    fn feed(&mut self, bytes: &[u8]) -> Result<(), Refuse> {
        for byte in bytes {
            self.lexer.step(*byte, &mut self.events)?;
            self.drain()?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<DumpScan, Refuse> {
        self.lexer.finish(&mut self.events)?;
        self.drain()?;
        if !self.stmt.is_empty() {
            return Err("a statement without its terminating ';'");
        }
        if self.in_block {
            return Err("a routine block that is never closed");
        }
        Ok(DumpScan {
            names: self.all,
            switches: self.names.switches,
            references: self.names.all,
            complete: self.trailer,
        })
    }
}

/// Scans SQL text; routines, triggers and events are refused.
pub fn scan_text(text: &str) -> Result<DumpScan, BackupError> {
    scan_text_with(text, false)
}

/// Scans SQL text; `allow_routines` accepts routine, trigger and event definitions.
pub fn scan_text_with(text: &str, allow_routines: bool) -> Result<DumpScan, BackupError> {
    let mut scanner = Scanner::new(allow_routines);
    scanner
        .feed(text.as_bytes())
        .map_err(BackupError::UnreadableDump)?;
    scanner.finish().map_err(BackupError::UnreadableDump)
}

/// [`scan_dump_with`] with routines, triggers and events refused.
pub fn scan_dump(reader: &mut impl Read) -> Result<DumpScan, BackupError> {
    scan_dump_with(reader, false)
}

/// Scans a dump from the reader's current position to its end, in chunks, so line length does not
/// matter. The caller passes the same open file it later gives to the `mysql` client.
/// `allow_routines` is the restore's `--allow-routines`: without it a `DELIMITER ;;` block or a
/// `CREATE`/`DROP` of a trigger, procedure, function or event refuses the dump.
pub fn scan_dump_with(
    reader: &mut impl Read,
    allow_routines: bool,
) -> Result<DumpScan, BackupError> {
    let mut scanner = Scanner::new(allow_routines);
    let mut buf = vec![0u8; CHUNK];
    loop {
        let read = reader
            .read(&mut buf)
            .map_err(|e| BackupError::Io(e.kind().to_string()))?;
        if read == 0 {
            return scanner.finish().map_err(BackupError::UnreadableDump);
        }
        scanner
            .feed(&buf[..read])
            .map_err(BackupError::UnreadableDump)?;
    }
}
