//! The comment states of the lexer: `-- `, `#` and `/* ... */`, and the end of `/*! ... */`.

use super::super::tok::{Event, Refuse};
use super::{COMMENT_CAP, CONTROL, Lexer, St};

const DASH_HIGH: Refuse = "a byte above 0x7F right after `--`, which a charset may read as a space";
pub(super) const DASH_CR: Refuse =
    "a carriage return right after `--` that is not part of a CRLF line end";
pub(super) const DASHES: Refuse = "`--` that does not start a comment (write `- -`)";

impl Lexer {
    /// Handles `b` in a comment state; true means `b` must be handled again in the new state.
    pub(super) fn in_comment(&mut self, b: u8, out: &mut Vec<Event>) -> Result<bool, Refuse> {
        match self.st {
            St::DashDash if matches!(b, b' ' | b'\t' | b'\n') => {
                return self.dash_comment();
            }
            // `--` then CR: the client and the server would both start a comment here, but only the
            // CRLF line end `mysqldump` writes on Windows (`--\r\n`) is accepted; any other byte
            // after the CR (`--\r'`) is refused rather than relied on.
            St::DashDash if b == b'\r' => self.st = St::DashCr,
            St::DashCr if b == b'\n' => {
                return self.dash_comment();
            }
            St::DashCr => return Err(DASH_CR),
            // Anything else is refused: clients see a comment at other bytes than the server here. They
            // count what their charset calls whitespace (0xA0 in `latin1`), a third `-`, and in MariaDB
            // any `--` before a statement; and `--/**/x` or `--#` reaches the server as `-- `.
            St::DashDash if b.is_ascii_control() => return Err(CONTROL),
            St::DashDash if !b.is_ascii() => return Err(DASH_HIGH),
            St::DashDash => return Err(DASHES),
            St::Line if b == b'\n' => {
                self.st = St::Normal;
                out.push(Event::Comment(self.text()));
            }
            St::Line => self.put(b, COMMENT_CAP),
            // The client runs backslash commands (`\u db`, `\! cmd`) in an optimizer hint, unlike in
            // a plain comment. mysqldump never writes hints.
            St::BlockOpen if b == b'+' => return Err("an optimizer hint comment (/*+ ... */)"),
            St::BlockOpen if b == b'!' => self.start_exec(),
            St::BlockOpen if b == b'M' => self.st = St::BlockM,
            // `/*M! ... */` is code for MariaDB only. The Oracle client reads a plain comment that ends
            // at the first `*/`, even in a quote, so a statement could end somewhere else for it.
            St::BlockM if b == b'!' => return Err("a MariaDB executable comment (/*M! ... */)"),
            St::BlockOpen | St::BlockM => {
                self.outside_block()?;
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
            St::ExecEnd if b == b'*' => return Err("`*/*`, where the client opens a comment"),
            St::ExecEnd => {
                self.st = St::Normal;
                return Ok(true);
            }
            _ => return Err("a lexer state without a rule"),
        }
        Ok(false)
    }
}
