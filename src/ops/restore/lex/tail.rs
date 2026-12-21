//! The end of the lexer's work: words that open a `DELIMITER` line, the `DELIMITER` argument itself,
//! and the checks when the input ends.

use super::super::tok::{Event, Refuse, Tok};
use super::{Lexer, St};

impl Lexer {
    pub(super) fn end_word(&mut self, out: &mut Vec<Event>) -> Result<(), Refuse> {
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

    pub(super) fn delimiter(&mut self, out: &mut Vec<Event>) -> Result<(), Refuse> {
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

    /// Ends the input; refuses an unterminated string, comment or routine block.
    pub(in super::super) fn finish(&mut self, out: &mut Vec<Event>) -> Result<(), Refuse> {
        match self.st {
            St::Normal => {}
            St::Word => self.end_word(out)?,
            St::Slash => self.tok(out, Tok::Punct(b'/')),
            St::Dash => self.tok(out, Tok::Punct(b'-')),
            St::DashDash => {
                self.tok(out, Tok::Punct(b'-'));
                self.tok(out, Tok::Punct(b'-'));
            }
            St::DashCr => return Err(super::DASH_CR),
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
