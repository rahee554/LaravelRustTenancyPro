//! Version comments (`/*!NNNNN ... */`): their number, and text the server may skip.
//!
//! A server that skips such a comment does not read its text: it looks for the next `*/`, also in
//! a string, a quoted name or a line comment, and counts a `/*` there as a nested comment. The
//! comment would end somewhere else than for a server that runs it, so both are refused there. In a
//! plain comment `/*` is refused too: the client ends one that holds `/*!` later than the server.

use super::super::tok::Refuse;
use super::{Lexer, St, is_word};

const NUMBER: Refuse =
    "a version comment whose number is not five or six digits, the first not 0, and a space";
const HIDDEN_END: Refuse = "`*/` or `/*` in a string, name or line comment in a version comment";

impl Lexer {
    /// Which executable comment the last token is in, counted from 1; 0 outside one.
    pub(in super::super) fn comment(&self) -> u64 {
        if self.exec { self.execs } else { 0 }
    }

    /// The version number of that comment; 0 outside one, or when it has none and always runs.
    pub(in super::super) fn version(&self) -> u32 {
        if self.exec { self.version } else { 0 }
    }

    pub(super) fn start_exec(&mut self) {
        self.exec = true;
        self.execs += 1;
        self.version = 0;
        self.begin();
        self.st = St::ExecDigits;
    }

    /// The digits after `/*!` ended at `next`. Servers disagree about any other count of digits
    /// and about a word glued to them (`/*!500011a.b */`), so those are refused.
    pub(super) fn end_digits(&mut self, next: u8) -> Result<(), Refuse> {
        self.st = St::Normal;
        if self.buf.is_empty() {
            return Ok(());
        }
        if !matches!(self.buf.len(), 5 | 6) || self.buf[0] == b'0' || is_word(next) {
            return Err(NUMBER);
        }
        self.version = self.text().parse().map_err(|_| NUMBER)?;
        Ok(())
    }

    /// Checks `b` and the byte before it, before `b` is read.
    pub(super) fn check_hidden_end(&mut self, b: u8) -> Result<(), Refuse> {
        let pair = (std::mem::replace(&mut self.last, b), b);
        let text = matches!(self.st, St::Str(_) | St::StrEsc(_) | St::Back | St::Line);
        if self.exec && text && matches!(pair, (b'*', b'/') | (b'/', b'*')) {
            return Err(HIDDEN_END);
        }
        if pair == (b'/', b'*') && matches!(self.st, St::Block | St::BlockStar) {
            return Err("a comment inside a comment");
        }
        Ok(())
    }
}
