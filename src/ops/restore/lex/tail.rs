//! The end of the lexer's work: words that open a `DELIMITER` line, the `DELIMITER` argument itself,
//! and the checks when the input ends.

use super::super::tok::{Event, Refuse, Tok};
use super::{Lexer, St};

impl Lexer {
    pub(super) fn end_word(&mut self, out: &mut Vec<Event>) -> Result<(), Refuse> {
        let word = self.text();
        self.st = St::Normal;
        if self.delimiter_word(&word)? {
            self.begin();
            self.st = St::DelimLine;
            return Ok(());
        }
        self.tok(out, Tok::Word(word));
        Ok(())
    }

    pub(super) fn delimiter(&mut self, out: &mut Vec<Event>) -> Result<(), Refuse> {
        if self.long {
            return Err("DELIMITER longer than the scan buffer");
        }
        let arg = self.text();
        self.at_start = true;
        self.commented = false;
        // Exactly one space and nothing after the delimiter. `mysqldump` on Windows ends lines with
        // CRLF and the client there drops the CR; elsewhere it would become part of the delimiter.
        let arg = arg
            .strip_suffix('\r')
            .filter(|_| cfg!(windows))
            .unwrap_or(&arg);
        match (arg, self.double) {
            (" ;;", false) => {
                self.double = true;
                out.push(Event::Block(true));
            }
            (" ;", true) => {
                self.double = false;
                out.push(Event::Block(false));
            }
            _ => return Err("DELIMITER other than ';;' around a routine and ';' after it"),
        }
        Ok(())
    }

    /// Ends the input; refuses an unterminated string, comment or routine block.
    pub(in super::super) fn finish(&mut self, out: &mut Vec<Event>) -> Result<(), Refuse> {
        match self.st {
            St::Normal | St::ExecEnd => {}
            St::Word => self.end_word(out)?,
            St::Slash => self.tok(out, Tok::Punct(b'/')),
            St::Dash => self.tok(out, Tok::Punct(b'-')),
            St::DashDash => return Err(super::comment::DASHES),
            St::DashCr => return Err(super::comment::DASH_CR),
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
