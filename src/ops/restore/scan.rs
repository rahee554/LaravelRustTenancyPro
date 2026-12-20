//! Reads a dump through [`Lexer`] and [`Stmt`] and reports the databases it names, whether it ends
//! with the `-- Dump completed` line `mysqldump` writes last, or why it cannot be read.
//!
//! The scan is deny by default: the first statement that is not a shape `mysqldump` writes
//! refuses the whole dump. See [`super::head`] and [`super::set_stmt`].

use std::io::Read;

use super::BackupError;
use super::lex::Lexer;
use super::stmt::{Stmt, add_name};
use super::tok::{Event, Refuse};

const CHUNK: usize = 64 * 1024;
const TRAILER: &str = "Dump completed";

/// What a readable dump holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpScan {
    /// Every database the dump names, in order of first appearance.
    pub names: Vec<String>,
    /// The dump ends with `mysqldump`'s completion line, so it is not a partial file.
    pub complete: bool,
}

struct Scanner {
    lexer: Lexer,
    stmt: Stmt,
    in_block: bool,
    names: Vec<String>,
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
    fn new() -> Self {
        Self {
            lexer: Lexer::new(),
            stmt: Stmt::new(),
            in_block: false,
            names: Vec::new(),
            trailer: false,
            events: Vec::new(),
        }
    }

    fn drain(&mut self) -> Result<(), Refuse> {
        for event in std::mem::take(&mut self.events) {
            match event {
                Event::Comment(text) => {
                    self.trailer = text.trim_start().starts_with(TRAILER);
                    if let Some(name) = header_name(&text) {
                        add_name(&mut self.names, name);
                    }
                }
                Event::Tok(tok) => {
                    self.trailer = false;
                    self.stmt.push(tok, &mut self.names)?;
                }
                Event::End => {
                    self.trailer = false;
                    let stmt = std::mem::replace(&mut self.stmt, Stmt::new());
                    stmt.finish(self.in_block, &mut self.names)?;
                }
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
            names: self.names,
            complete: self.trailer,
        })
    }
}

/// Scans SQL text.
pub fn scan_text(text: &str) -> Result<DumpScan, BackupError> {
    let mut scanner = Scanner::new();
    scanner
        .feed(text.as_bytes())
        .map_err(BackupError::UnreadableDump)?;
    scanner.finish().map_err(BackupError::UnreadableDump)
}

/// Scans a dump from the reader's current position to its end, in chunks, so line length does not
/// matter. The caller passes the same open file it later gives to the `mysql` client.
pub fn scan_dump(reader: &mut impl Read) -> Result<DumpScan, BackupError> {
    let mut scanner = Scanner::new();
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
