//! A strict RFC 8259 reader. A lone surrogate is refused: no engine stores it.

use std::collections::BTreeMap;

use super::super::family::ValueProblem;
use super::{Json, MAX_DEPTH, by_value};

pub(super) fn document(text: &str) -> Result<Json, ValueProblem> {
    let mut parser = Parser { text, at: 0 };
    let value = parser.value(0)?;
    parser.space();
    if parser.at == text.len() {
        Ok(value)
    } else {
        Err(ValueProblem::InvalidJson)
    }
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        if found {
            self.at += 1;
        }
        found
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, ValueProblem> {
        if depth > MAX_DEPTH {
            return Err(ValueProblem::InvalidJson);
        }
        self.space();
        match self.peek() {
            Some(b'"') => self.string().map(Json::Text),
            Some(b'[') => self.array(depth),
            Some(b'{') => self.object(depth),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => {
                for (word, value) in [
                    ("null", Json::Null),
                    ("true", Json::Bool(true)),
                    ("false", Json::Bool(false)),
                ] {
                    if self.text[self.at..].starts_with(word) {
                        self.at += word.len();
                        return Ok(value);
                    }
                }
                Err(ValueProblem::InvalidJson)
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, ValueProblem> {
        self.at += 1;
        let mut items = Vec::new();
        self.space();
        if self.eat(b']') {
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.space();
            if self.eat(b']') {
                return Ok(Json::Array(items));
            }
            if !self.eat(b',') {
                return Err(ValueProblem::InvalidJson);
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, ValueProblem> {
        self.at += 1;
        let mut entries = BTreeMap::new();
        self.space();
        if self.eat(b'}') {
            return Ok(Json::Object(entries));
        }
        loop {
            self.space();
            if self.peek() != Some(b'"') {
                return Err(ValueProblem::InvalidJson);
            }
            let key = self.string()?;
            self.space();
            if !self.eat(b':') {
                return Err(ValueProblem::InvalidJson);
            }
            entries.insert(key, self.value(depth + 1)?);
            self.space();
            if self.eat(b'}') {
                return Ok(Json::Object(entries));
            }
            if !self.eat(b',') {
                return Err(ValueProblem::InvalidJson);
            }
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Result<Json, ValueProblem> {
        let start = self.at;
        self.eat(b'-');
        if !self.eat(b'0') && self.digits() == 0 {
            return Err(ValueProblem::InvalidJson);
        }
        if self.eat(b'.') && self.digits() == 0 {
            return Err(ValueProblem::InvalidJson);
        }
        if self.eat(b'e') || self.eat(b'E') {
            let _ = self.eat(b'+') || self.eat(b'-');
            if self.digits() == 0 {
                return Err(ValueProblem::InvalidJson);
            }
        }
        let raw = &self.text[start..self.at];
        by_value(raw)?;
        Ok(Json::Number(raw.to_owned()))
    }

    fn string(&mut self) -> Result<String, ValueProblem> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let c = self.next_char()?;
            match c {
                '"' => return Ok(out),
                '\\' => out.push(self.escape()?),
                c if c < ' ' => return Err(ValueProblem::InvalidJson),
                c => out.push(c),
            }
        }
    }

    fn next_char(&mut self) -> Result<char, ValueProblem> {
        let c = self.text[self.at..]
            .chars()
            .next()
            .ok_or(ValueProblem::InvalidJson)?;
        self.at += c.len_utf8();
        Ok(c)
    }

    fn escape(&mut self) -> Result<char, ValueProblem> {
        Ok(match self.next_char()? {
            '"' => '"',
            '\\' => '\\',
            '/' => '/',
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let mut code = self.hex()?;
                if (0xD800..0xDC00).contains(&code) {
                    if !(self.eat(b'\\') && self.eat(b'u')) {
                        return Err(ValueProblem::InvalidJson);
                    }
                    let low = self.hex()?;
                    if !(0xDC00..0xE000).contains(&low) {
                        return Err(ValueProblem::InvalidJson);
                    }
                    code = 0x1_0000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                }
                // A lone low surrogate is no character.
                char::from_u32(code).ok_or(ValueProblem::InvalidJson)?
            }
            _ => return Err(ValueProblem::InvalidJson),
        })
    }

    fn hex(&mut self) -> Result<u32, ValueProblem> {
        let mut code = 0;
        for _ in 0..4 {
            let digit = self
                .next_char()?
                .to_digit(16)
                .ok_or(ValueProblem::InvalidJson)?;
            code = code * 16 + digit;
        }
        Ok(code)
    }
}
