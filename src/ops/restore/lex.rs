//! A byte-at-a-time SQL lexer for the restore check.
//!
//! It turns the dump into tokens and statement ends. It follows the `mysql` client, not the SQL
//! standard: executable comments (`/*! ... */`) are code, `--` needs a following space. State carries
//! across read chunks. Only the shapes `mysqldump` writes are accepted; the rest is refused with a
//! reason:
//!
//! - a backslash outside a string (`\r`, `\T`, `\P`, `\!` and every other client command);
//! - a byte above 0x7F outside a string, comment or backtick name;
//! - a `$` outside a string, comment or backtick name (a dollar-quoted string in the client);
//! - a `/*` inside an executable comment (see also [`version`]), a NUL byte, an unterminated string or comment;
//! - `/*M! ... */`, `/*+ ... */`, and a statement that ends inside an executable comment;
//! - `--` followed by anything but a space, a tab or a line end;
//! - `DELIMITER` in any form but the lines `DELIMITER ;;` and `DELIMITER ;` around a routine, and
//!   a line whose newline the client drops (see [`line`]).

use super::tok::{Event, Refuse, Tok};

mod comment;
mod line;
mod tail;
mod version;

const WORD_CAP: usize = 256;
const STR_CAP: usize = 256;
const COMMENT_CAP: usize = 4096;
const DELIM_CAP: usize = 64;
const NON_ASCII: Refuse = "a byte above 0x7F outside a string, quoted name or comment";
const CONTROL: Refuse = "a control byte (vertical tab, form feed, ...) outside a string or comment";

#[derive(Clone, Copy, PartialEq, Eq)]
enum St {
    Normal,
    Word,
    Slash,
    Dash,
    DashDash,
    DashCr,
    Line,
    BlockOpen,
    BlockM,
    Block,
    BlockStar,
    ExecDigits,
    Star,
    ExecEnd,
    Str(u8),
    StrEsc(u8),
    Back,
    BackQ,
    DelimLine,
}

pub(super) struct Lexer {
    st: St,
    exec: bool,
    /// How many executable comments were opened so far.
    execs: u64,
    /// The number of the last one, 0 without a number.
    version: u32,
    /// The byte before the current one.
    last: u8,
    buf: Vec<u8>,
    long: bool,
    double: bool,
    semi: bool,
    /// No token of the current statement was read yet.
    at_start: bool,
    /// A comment of any kind was read since the last statement ended.
    commented: bool,
    /// The first bytes of the physical line, and how many bytes of it were read.
    line: [u8; 9],
    column: usize,
    /// Where in the line the last `-` that may open a comment is.
    dash: usize,
}

/// `$` is not a word byte: see the `$` arm in [`Lexer::normal`].
fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

impl Lexer {
    pub(super) fn new() -> Self {
        Self {
            st: St::Normal,
            exec: false,
            execs: 0,
            version: 0,
            last: 0,
            buf: Vec::new(),
            long: false,
            double: false,
            semi: false,
            at_start: true,
            commented: false,
            line: [0; 9],
            column: 0,
            dash: 0,
        }
    }

    fn begin(&mut self) {
        self.buf.clear();
        self.long = false;
    }

    fn put(&mut self, b: u8, cap: usize) {
        if self.buf.len() < cap {
            self.buf.push(b);
        } else {
            self.long = true;
        }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.buf).into_owned()
    }

    /// Feeds one byte; events are appended to `out`.
    pub(super) fn step(&mut self, b: u8, out: &mut Vec<Event>) -> Result<(), Refuse> {
        if b == 0 {
            return Err("a NUL byte in the dump");
        }
        self.check_hidden_end(b)?;
        self.check_line(b)?;
        if self.semi && !(self.st == St::Normal && b == b';') {
            self.semi = false;
            self.tok(out, Tok::Punct(b';'));
        }
        while self.once(b, out)? {}
        Ok(())
    }

    fn normal(&mut self, b: u8, out: &mut Vec<Event>) -> Result<bool, Refuse> {
        match b {
            b'\\' => return Err("a backslash command (\\r, \\T, \\P, \\!, ...)"),
            b';' if self.double && !self.semi => self.semi = true,
            b';' => {
                self.semi = false;
                self.end(out)?;
            }
            b'/' => self.st = St::Slash,
            b'-' => {
                self.dash = self.column - 1;
                self.st = St::Dash;
            }
            b'#' => {
                self.outside_block()?;
                self.line_comment()?;
            }
            b'*' if self.exec => self.st = St::Star,
            b'\'' | b'"' => {
                self.begin();
                self.st = St::Str(b);
            }
            b'`' => {
                self.begin();
                self.st = St::Back;
            }
            // A current Oracle client opens a dollar-quoted string (`$$ ... $$`, `$tag$ ... $tag$`)
            // at a `$`, depending on the byte before it and the charset; inside it `;`, quotes and
            // comments are text. So every `$` here is refused, also one that ends a word (`a$$`,
            // `\xC0$$`). mysqldump quotes every name in backticks.
            b'$' => return Err("a dollar sign outside a string or quoted name ($$ ... $$)"),
            _ if is_word(b) => {
                self.begin();
                self.put(b, WORD_CAP);
                self.st = St::Word;
            }
            b' ' | b'\t' | b'\n' | b'\r' => {}
            // The client and the server disagree about vertical tab, form feed and the other
            // control bytes, so they are never accepted between tokens.
            _ if b.is_ascii_control() => return Err(CONTROL),
            // Collations read an accented letter as the plain one, in a variable (`sql_modé`) or, for
            // a MariaDB client, in `delimiter`; and some clients join it to a word before a comment.
            _ if !b.is_ascii() => return Err(NON_ASCII),
            _ => self.tok(out, Tok::Punct(b)),
        }
        Ok(false)
    }

    /// Handles `b` in the current state; true means `b` must be handled again in the new state.
    fn once(&mut self, b: u8, out: &mut Vec<Event>) -> Result<bool, Refuse> {
        match self.st {
            St::Normal => return self.normal(b, out),
            St::Word if is_word(b) => self.put(b, WORD_CAP),
            St::Word => {
                self.end_word(out)?;
                return Ok(true);
            }
            St::Slash if b == b'*' && self.exec => return Err("a comment inside a comment"),
            St::Slash if b == b'*' => {
                self.commented = true;
                self.st = St::BlockOpen;
            }
            St::Slash => {
                self.st = St::Normal;
                self.tok(out, Tok::Punct(b'/'));
                return Ok(true);
            }
            St::Dash if b == b'-' => self.st = St::DashDash,
            St::Dash => {
                self.st = St::Normal;
                self.tok(out, Tok::Punct(b'-'));
                return Ok(true);
            }
            St::ExecDigits if b.is_ascii_digit() => self.put(b, DELIM_CAP),
            St::ExecDigits => {
                self.end_digits(b)?;
                return Ok(true);
            }
            St::Star if b == b'/' => {
                self.st = St::ExecEnd;
                self.exec = false;
            }
            St::Star => {
                self.st = St::Normal;
                self.tok(out, Tok::Punct(b'*'));
                return Ok(true);
            }
            St::Str(q) if b == b'\\' => {
                self.put(b, STR_CAP);
                self.st = St::StrEsc(q);
            }
            St::Str(q) if b == q => {
                self.st = St::Normal;
                let (text, long) = (self.text(), self.long);
                self.tok(out, Tok::Str { text, long });
            }
            St::Str(_) => self.put(b, STR_CAP),
            St::StrEsc(q) => {
                self.put(b, STR_CAP);
                self.st = St::Str(q);
            }
            St::Back if b == b'`' => self.st = St::BackQ,
            St::Back => self.put(b, WORD_CAP),
            St::BackQ if b == b'`' => {
                self.put(b, WORD_CAP);
                self.st = St::Back;
            }
            St::BackQ => {
                self.st = St::Normal;
                let name = self.text();
                self.tok(out, Tok::Quoted(name));
                return Ok(true);
            }
            St::DelimLine if b == b'\n' => {
                self.st = St::Normal;
                self.delimiter(out)?;
            }
            St::DelimLine => self.put(b, DELIM_CAP),
            _ => return self.in_comment(b, out),
        }
        Ok(false)
    }
}
