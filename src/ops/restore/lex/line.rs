//! Where the client's own line parser (`add_line` in `client/mysql.cc`) reads something else than the
//! server's lexer, which the rest of [`super`] follows.
//!
//! It finds a comment, a quote or a delimiter by other rules: `/*!` inside a plain comment moves the
//! end of that comment, and `---` or `*/*` start one at another byte. A dump could use the difference
//! to hide a statement in what this scanner takes for a string or comment. `mysqldump` needs none of
//! these forms, so they are refused instead of modelled. Outside a `DELIMITER ;;` block, where it
//! writes no text of its users unquoted, [`Lexer::outside_block`] allows only what it does write:
//! `-- ` comments at the start of a line between statements, and strings and names on one line.
//! `tests/client.rs` compares the statement ends with a port of `add_line`.
//!
//! The word `delimiter` at the start of a line is special too.
//!
//! The `mysql` client reads `DELIMITER` only at the start of a line and only while its statement
//! buffer is empty. Everywhere else the word is statement text, so a scanner that switched there
//! would split the dump at other places than the client. [`Lexer::delimiter_word`] therefore
//! accepts exactly the line `mysqldump` writes. A longer word (`delimiter;;`, `delimiter_x`) is a
//! command for a client in binary mode and text for one that is not, so it cannot start a
//! statement either.
//!
//! The client also drops the newline of a line that starts with these bytes and is not a command,
//! which glues the next line to it: `delimiter_a` LF `b.t` is `delimiter_ab.t` for the server.
//! [`Lexer::check_line`] refuses that, also when the line starts inside a string that ends in it.

use super::super::tok::{Event, Refuse, Tok};
use super::{Lexer, St};

const WORD: &[u8; 9] = b"delimiter";
const PLACE: Refuse =
    "DELIMITER that is not alone at the start of its own line, right after a statement";
const STRICT: Refuse = "a comment, or a line end in a string or name, where mysqldump writes none";
const NAME_LINE: Refuse = "a line end in a quoted name";
const LONG: Refuse = "a line longer than the client reads in one piece";
/// Half of the client's `MAX_BATCH_BUFFER_SIZE`; it cuts a longer line and may split a token.
/// The unit tests use 1 MiB.
const MAX_LINE: usize = if cfg!(test) { 1 } else { 512 } * 1024 * 1024;
const JOINED: Refuse =
    "a line that starts with `delimiter`, which the client joins to the next line";

/// `b` as a MariaDB client compares it with `delimiter`, in the collation `latin1_swedish_ci`, which
/// ignores case and accents: `d\xE9limiter` is the command too.
fn fold(b: u8) -> u8 {
    match b {
        0xC8..=0xCB | 0xE8..=0xEB => b'e',
        0xCC..=0xCF | 0xEC..=0xEF => b'i',
        0xD0 | 0xF0 => b'd',
        _ => b.to_ascii_lowercase(),
    }
}

impl Lexer {
    pub(super) fn tok(&mut self, out: &mut Vec<Event>, tok: Tok) {
        // MySQL 8.4 drops a buffer that holds only comments, executable or still open ones too,
        // when the next line is a `DELIMITER` command, so for it no statement has started yet.
        self.at_start &= self.exec;
        out.push(Event::Tok(tok));
    }

    /// The statement ended. In an executable comment the server would get two halves of it.
    pub(super) fn end(&mut self, out: &mut Vec<Event>) -> Result<(), Refuse> {
        if self.exec {
            return Err("a statement that ends inside a version comment");
        }
        self.at_start = true;
        self.commented = false;
        out.push(Event::End);
        Ok(())
    }

    /// Refuses what `mysqldump` writes only inside a routine.
    pub(super) fn outside_block(&self) -> Result<(), Refuse> {
        self.double.then_some(()).ok_or(STRICT)
    }

    /// Enters a `--` comment whose text starts at the current byte.
    pub(super) fn dash_comment(&mut self) -> Result<bool, Refuse> {
        if self.dash != 0 || !self.at_start || self.exec {
            self.outside_block()?;
        }
        self.line_comment()
    }

    /// MySQL 8.4 keeps an indented comment in its buffer, and a `DELIMITER` after it is text.
    pub(super) fn line_comment(&mut self) -> Result<bool, Refuse> {
        self.commented = true;
        self.begin();
        self.st = St::Line;
        Ok(true)
    }

    /// Follows the physical line, before `b` is read.
    pub(super) fn check_line(&mut self, b: u8) -> Result<(), Refuse> {
        if b != b'\n' {
            if let Some(byte) = self.line.get_mut(self.column) {
                *byte = b;
            }
            self.column += 1;
            return (self.column <= MAX_LINE).then_some(()).ok_or(LONG);
        }
        let starts = self.column >= WORD.len() && self.line.map(fold) == *WORD;
        self.column = 0;
        match self.st {
            St::Str(_) | St::StrEsc(_) => self.outside_block()?,
            // The client drops a backslash at the end of the line, which makes it another name.
            St::Back => return Err(NAME_LINE),
            _ => {}
        }
        // The client keeps the newline inside a string or a block comment.
        let kept = matches!(
            self.st,
            St::Str(_) | St::StrEsc(_) | St::Block | St::BlockStar | St::DelimLine
        );
        (kept || !starts).then_some(()).ok_or(JOINED)
    }

    /// `word` ended at the current byte. True when it is the `DELIMITER` of a command line.
    pub(super) fn delimiter_word(&self, word: &str) -> Result<bool, Refuse> {
        let bytes = word.as_bytes();
        let prefix = bytes
            .get(..WORD.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(WORD));
        if !prefix || !self.at_start {
            return Ok(false);
        }
        if self.exec {
            return Err("DELIMITER inside a comment");
        }
        // The current byte is the one after the word, so a word at column 0 ends at 10.
        let alone = bytes.len() == WORD.len() && self.column == WORD.len() + 1;
        (alone && !self.commented).then_some(true).ok_or(PLACE)
    }
}
