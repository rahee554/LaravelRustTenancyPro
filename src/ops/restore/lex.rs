//! A byte-at-a-time SQL lexer for the restore check.
//!
//! It turns the dump into tokens and statement ends. It follows the `mysql` client, not the SQL
//! standard: executable comments (`/*! ... */`) are code, `/*M! ... */` and `/*+ ... */` are refused, `--` needs a following
//! space, and `;` inside an executable comment ends the statement. State carries across read
//! chunks, so no line length limit applies. Only the shapes `mysqldump` writes are accepted; the
//! rest is refused with a reason:
//!
//! - a backslash outside a string (`\r`, `\T`, `\P`, `\!` and every other client command);
//! - a `$` outside a string, comment or backtick name (a dollar-quoted string in the client);
//! - a `/*` inside an executable comment, a NUL byte, an unterminated string or comment;
//! - `--` followed by a control byte other than tab and LF (CR only as part of a CRLF line end),
//!   or by a byte above 0x7F;
//! - `DELIMITER` with anything but the routine delimiter `;;` to enter and `;` to leave it, or
//!   with an argument longer than the line buffer.

use super::tok::{Event, Refuse, Tok};

mod tail;

const WORD_CAP: usize = 256;
const STR_CAP: usize = 256;
const COMMENT_CAP: usize = 4096;
const DELIM_CAP: usize = 64;
const CONTROL: Refuse = "a control byte (vertical tab, form feed, ...) outside a string or comment";
const DASH_HIGH: Refuse = "a byte above 0x7F right after `--`, which a charset may read as a space";
const DASH_CR: Refuse = "a carriage return right after `--` that is not part of a CRLF line end";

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

/// `$` is not a word byte: see the `$` arm in [`Lexer::normal`].
fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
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
            // A current Oracle client opens a dollar-quoted string (`$$ ... $$`, `$tag$ ... $tag$`)
            // at a `$` whose previous byte is not an identifier byte of its charset (or that starts
            // a line); inside it `;`, quotes and comments are text. Whether a byte counts depends
            // on the charset's `ident_map` and on multibyte ends, so every `$` outside a string,
            // comment or backtick name is refused, also inside a word (`a$$`, `\xC0$$`): a `$`
            // that ends a word also arrives here. mysqldump quotes every name in backticks.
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
            _ => self.tok(out, Tok::Punct(b)),
        }
        Ok(false)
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
            St::DashDash if matches!(b, b' ' | b'\t' | b'\n') => {
                self.begin();
                self.st = St::Line;
                return Ok(true);
            }
            // `--` then CR: the client and the server would both start a comment here, but only the
            // CRLF line end `mysqldump` writes on Windows (`--\r\n`) is accepted; any other byte
            // after the CR (`--\r'`) is refused rather than relied on.
            St::DashDash if b == b'\r' => self.st = St::DashCr,
            St::DashCr if b == b'\n' => {
                self.begin();
                self.st = St::Line;
                return Ok(true);
            }
            St::DashCr => return Err(DASH_CR),
            // The client starts a `--` comment for every byte its charset calls whitespace
            // (`my_isspace`: vertical tab and form feed too, 0xA0 in `latin1`), the server also
            // for any control byte. Treating one as `- -` would let a quote after it open a string
            // here that hides the next lines (`--\x0B '` then `DROP DATABASE other;`), so every
            // control byte but tab, LF and the CR of a CRLF, and every byte above 0x7F, is refused
            // rather than guessed at. Printable ASCII is never whitespace, so `--x` stays two
            // minus signs.
            St::DashDash if b.is_ascii_control() => return Err(CONTROL),
            St::DashDash if !b.is_ascii() => return Err(DASH_HIGH),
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
            // `/*+ ... */` is an optimizer hint: the mysql client still runs backslash commands
            // inside it (`\u db`, `\C charset`, `\! cmd`), unlike a plain comment. mysqldump
            // never writes hints, so a dump with one is refused rather than scanned as a comment.
            St::BlockOpen if b == b'+' => return Err("an optimizer hint comment (/*+ ... */)"),
            St::BlockOpen if b == b'!' => self.start_exec(),
            St::BlockOpen if b == b'M' => self.st = St::BlockM,
            // `/*M! ... */` is MariaDB-only executable code. The Oracle mysql client reads it as a plain
            // comment that ends at the first `*/` even inside a quote, so the scanner and the client
            // would disagree about where a statement ends. Refused rather than scanned.
            St::BlockM if b == b'!' => return Err("a MariaDB executable comment (/*M! ... */)"),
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
}
