//! A byte-at-a-time SQL lexer for the restore check.
//!
//! It turns the dump into tokens and statement ends. It follows the `mysql` client, not the SQL
//! standard: executable comments (`/*! ... */`, `/*M! ... */`) are code, `--` needs a following
//! space, and `;` inside an executable comment ends the statement. State carries across read
//! chunks, so no line length limit applies. Only the shapes `mysqldump` writes are accepted; the
//! rest is refused with a reason:
//!
//! - a backslash outside a string (`\r`, `\T`, `\P`, `\!` and every other client command);
//! - a `/*` inside an executable comment, a NUL byte, an unterminated string or comment;
//! - `DELIMITER` with anything but the routine delimiter `;;` to enter and `;` to leave it, or
//!   with an argument longer than the line buffer.

use super::tok::{Event, Refuse, Tok};

const WORD_CAP: usize = 256;
const STR_CAP: usize = 256;
const COMMENT_CAP: usize = 4096;
const DELIM_CAP: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum St {
    Normal,
    Word,
    Slash,
    Dash,
    DashDash,
    Line,
    BlockOpen,
    BlockM,
    Block,
    BlockStar,
    ExecDigits,
    Star,
    Str(u8),
    StrEsc(u8),
    Back,
    BackQ,
    DelimLine,
}

pub(super) struct Lexer {
    st: St,
    exec: bool,
    buf: Vec<u8>,
    long: bool,
    double: bool,
    semi: bool,
    at_start: bool,
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

impl Lexer {
    pub(super) fn new() -> Self {
        Self {
            st: St::Normal,
            exec: false,
            buf: Vec::new(),
            long: false,
            double: false,
            semi: false,
            at_start: true,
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

    fn tok(&mut self, out: &mut Vec<Event>, tok: Tok) {
        self.at_start = false;
        out.push(Event::Tok(tok));
    }

    fn end(&mut self, out: &mut Vec<Event>) {
        self.at_start = true;
        out.push(Event::End);
    }

    /// Feeds one byte; events are appended to `out`.
    pub(super) fn step(&mut self, b: u8, out: &mut Vec<Event>) -> Result<(), Refuse> {
        if b == 0 {
            return Err("a NUL byte in the dump");
        }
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
                self.end(out);
            }
            b'/' => self.st = St::Slash,
            b'-' => self.st = St::Dash,
            b'#' => {
                self.begin();
                self.st = St::Line;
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
            _ if is_word(b) => {
                self.begin();
                self.put(b, WORD_CAP);
                self.st = St::Word;
            }
            _ if b.is_ascii_whitespace() => {}
            _ => self.tok(out, Tok::Punct(b)),
        }
        Ok(false)
    }

    fn end_word(&mut self, out: &mut Vec<Event>) -> Result<(), Refuse> {
        let word = self.text();
        self.st = St::Normal;
        if self.at_start && word.eq_ignore_ascii_case("delimiter") {
            if self.exec {
                return Err("DELIMITER inside a comment");
            }
            self.begin();
            self.st = St::DelimLine;
            return Ok(());
        }
        self.tok(out, Tok::Word(word));
        Ok(())
    }

    fn delimiter(&mut self, out: &mut Vec<Event>) -> Result<(), Refuse> {
        if self.long {
            return Err("DELIMITER longer than the scan buffer");
        }
        let arg = self.text();
        self.at_start = true;
        match (arg.trim(), self.double) {
            (";;", false) => {
                self.double = true;
                out.push(Event::Block(true));
            }
            (";", true) => {
                self.double = false;
                out.push(Event::Block(false));
            }
            _ => return Err("DELIMITER other than ';;' around a routine and ';' after it"),
        }
        Ok(())
    }

    fn start_exec(&mut self) {
        self.exec = true;
        self.st = St::ExecDigits;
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
            St::Slash if b == b'*' => self.st = St::BlockOpen,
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
            St::DashDash if b.is_ascii_whitespace() => {
                self.begin();
                self.st = St::Line;
                return Ok(true);
            }
            St::DashDash => {
                self.st = St::Normal;
                self.tok(out, Tok::Punct(b'-'));
                self.tok(out, Tok::Punct(b'-'));
                return Ok(true);
            }
            St::Line if b == b'\n' => {
                self.st = St::Normal;
                out.push(Event::Comment(self.text()));
            }
            St::Line => self.put(b, COMMENT_CAP),
            St::BlockOpen if b == b'!' => self.start_exec(),
            St::BlockOpen if b == b'M' => self.st = St::BlockM,
            St::BlockM if b == b'!' => self.start_exec(),
            St::BlockOpen | St::BlockM => {
                self.st = St::Block;
                return Ok(true);
            }
            St::Block => {
                if b == b'*' {
                    self.st = St::BlockStar;
                }
            }
            St::BlockStar => match b {
                b'/' => self.st = St::Normal,
                b'*' => {}
                _ => self.st = St::Block,
            },
            St::ExecDigits if b.is_ascii_digit() => {}
            St::ExecDigits => {
                self.st = St::Normal;
                return Ok(true);
            }
            St::Star if b == b'/' => {
                self.st = St::Normal;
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
        }
        Ok(false)
    }

    /// Ends the input; refuses an unterminated string, comment or routine block.
    pub(super) fn finish(&mut self, out: &mut Vec<Event>) -> Result<(), Refuse> {
        match self.st {
            St::Normal => {}
            St::Word => self.end_word(out)?,
            St::Slash => self.tok(out, Tok::Punct(b'/')),
            St::Dash => self.tok(out, Tok::Punct(b'-')),
            St::DashDash => {
                self.tok(out, Tok::Punct(b'-'));
                self.tok(out, Tok::Punct(b'-'));
            }
            St::Line => out.push(Event::Comment(self.text())),
            St::BackQ => {
                let name = self.text();
                self.tok(out, Tok::Quoted(name));
            }
            St::DelimLine => self.delimiter(out)?,
            _ => return Err("an unterminated string or comment"),
        }
        if self.exec {
            return Err("an unterminated executable comment");
        }
        if self.semi {
            self.semi = false;
            self.tok(out, Tok::Punct(b';'));
        }
        Ok(())
    }
}
