//! The line parser of the `mysql` client in `--binary-mode`, from `client/mysql.cc`:
//! `read_and_execute`, `find_command`, `skip_over_comments_and_space` and `add_line`. The parts the
//! lexer refuses to reach are left out: backslash commands, optimizer hints and dollar quotes.

/// What both parsers report: where a statement ends, and where the delimiter changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Mark {
    End(usize),
    Delimiter(usize, Vec<u8>),
    /// Something the port does not model; the lexer must have refused it.
    Command(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Family {
    /// MySQL 8.4: sends comments, and looks behind them for a command.
    Mysql84,
    /// MySQL 8.0 and older: drops plain comments.
    Mysql80,
    MariaDb,
}

pub(super) const FAMILIES: [Family; 3] = [Family::Mysql84, Family::Mysql80, Family::MariaDb];

pub(super) struct Client {
    family: Family,
    preserve: bool,
    delimiter: Vec<u8>,
    buffer: Vec<u8>,
    in_string: u8,
    ml_comment: bool,
    marks: Vec<Mark>,
    sent: Vec<Vec<u8>>,
}

fn space(b: u8) -> bool {
    matches!(b, b' ' | 9..=13)
}

/// MySQL compares in the connection's charset, MariaDB always in `latin1_swedish_ci`.
fn is_delimiter_command(s: &[u8], family: Family) -> bool {
    let same = |(b, want): (&u8, &u8)| {
        let accented = match want {
            b'd' => matches!(b, 0xD0 | 0xF0),
            b'e' => matches!(b, 0xC8..=0xCB | 0xE8..=0xEB),
            b'i' => matches!(b, 0xCC..=0xCF | 0xEC..=0xEF),
            _ => false,
        };
        b.eq_ignore_ascii_case(want) || (family == Family::MariaDb && accented)
    };
    s.len() >= 9 && s.iter().zip(b"delimiter").all(same)
}

impl Client {
    /// The marks, and the statements as the server gets them.
    pub(super) fn read(family: Family, text: &[u8]) -> (Vec<Mark>, Vec<Vec<u8>>) {
        let mut client = Self {
            family,
            preserve: family == Family::Mysql84,
            delimiter: b";".to_vec(),
            buffer: Vec::new(),
            in_string: 0,
            ml_comment: false,
            marks: Vec::new(),
            sent: Vec::new(),
        };
        let mut start = 0;
        while start < text.len() {
            let len = text[start..].iter().position(|b| *b == b'\n');
            let end = len.map_or(text.len(), |n| start + n);
            let mut line = &text[start..end];
            if cfg!(windows) {
                line = line.strip_suffix(b"\r").unwrap_or(line);
            }
            client.line(line, start, end);
            start = end + 1;
        }
        (client.marks, client.sent)
    }

    fn skip_comments(&self, s: &[u8]) -> usize {
        if !self.preserve {
            return 0;
        }
        let (mut p, end) = (0, s.len());
        let open = |p: usize| p + 2 < end && s[p] == b'/' && s[p + 1] == b'*';
        loop {
            while p < end && space(s[p]) {
                p += 1;
            }
            if open(p) {
                p += 2;
                while p + 2 < end && s[p] != b'*' && s[p + 1] != b'/' {
                    p += 1;
                }
                if p + 2 < end && s[p] == b'*' && s[p + 1] == b'/' {
                    p += 2;
                }
            }
            if !(p < end && (space(s[p]) || open(p))) {
                return p;
            }
        }
    }

    /// The argument when `s` is a `DELIMITER` command.
    fn command(&self, s: &[u8]) -> Option<Vec<u8>> {
        let s = &s[s.iter().take_while(|b| space(**b)).count()..];
        let word = s.iter().position(|b| matches!(b, b' ' | b'\t'));
        let word = word.unwrap_or(s.len());
        if !is_delimiter_command(&s[..word], self.family) {
            return None;
        }
        let arg = s[word..].iter().skip_while(|b| space(**b));
        Some(arg.take_while(|b| !space(**b)).copied().collect())
    }

    fn line(&mut self, line: &[u8], start: usize, end: usize) {
        let skipped = self.skip_comments(&self.buffer);
        let empty = self.buffer.is_empty() || (self.preserve && skipped >= self.buffer.len());
        if empty && !self.ml_comment && self.in_string == 0 {
            let from = self.skip_comments(line);
            if let Some(arg) = self.command(&line[from..]) {
                self.buffer.clear();
                self.marks.push(Mark::Delimiter(end, arg.clone()));
                if !arg.is_empty() {
                    self.delimiter = arg;
                }
                return;
            }
        }
        self.add_line(line, start);
    }

    fn add_line(&mut self, line: &[u8], start: usize) {
        let at = |i: usize| line.get(i).copied().unwrap_or(0);
        if line.is_empty() && self.buffer.is_empty() {
            return;
        }
        let maria = self.family == Family::MariaDb;
        let (mut out, mut exec, mut need_space) = (Vec::new(), false, false);
        let mut pos = 0;
        while pos < line.len() {
            let c = line[pos];
            let quoted = self.in_string != 0;
            let blank = out.is_empty() && self.buffer.is_empty();
            if !self.preserve && space(c) && blank {
                pos += 1;
                continue;
            }
            if !self.ml_comment && c == b'\\' && !(maria && self.in_string == b'`') {
                pos += 1;
                if pos >= line.len() {
                    break;
                }
                if !quoted {
                    self.marks.push(Mark::Command(start + pos));
                    return;
                }
                out.push(b'\\');
                if self.in_string == b'`' && line[pos] == b'`' {
                    continue;
                }
                out.push(line[pos]);
            } else if !self.ml_comment && !quoted && line[pos..].starts_with(&self.delimiter) {
                pos += self.delimiter.len();
                self.marks.push(Mark::End(start + pos - 1));
                if self.preserve {
                    while space(at(pos)) {
                        out.push(at(pos));
                        pos += 1;
                    }
                }
                self.buffer.append(&mut out);
                let dash = at(pos) == b'-' && at(pos + 1) == b'-' && space(at(pos + 2));
                if self.preserve && (at(pos) == b'#' || dash) {
                    pos = line.len();
                }
                let from = self.skip_comments(&self.buffer);
                if self.command(&self.buffer[from..]).is_some() {
                    self.marks.push(Mark::Command(start + pos));
                    return;
                }
                self.sent.push(std::mem::take(&mut self.buffer));
                continue;
            } else if !self.ml_comment
                && !quoted
                && (c == b'#'
                    || (c == b'-'
                        && at(pos + 1) == b'-'
                        && (space(at(pos + 2)) || at(pos + 2) == 0 || (maria && blank))))
            {
                self.buffer.append(&mut out);
                if self.preserve && !self.buffer.is_empty() {
                    self.buffer.extend_from_slice(&line[pos..]);
                }
                break;
            } else if !quoted && c == b'/' && at(pos + 1) == b'*' && at(pos + 2) != b'!' {
                if self.preserve {
                    out.extend_from_slice(b"/*");
                }
                pos += 1;
                self.ml_comment = true;
                self.buffer.append(&mut out);
            } else if self.ml_comment && !exec && c == b'*' && at(pos + 1) == b'/' {
                if self.preserve {
                    out.extend_from_slice(b"*/");
                }
                pos += 1;
                self.ml_comment = false;
                self.buffer.append(&mut out);
                need_space = true;
            } else {
                if !quoted && c == b'/' && at(pos + 1) == b'*' {
                    exec = true;
                } else if !quoted && exec && c == b'*' && at(pos + 1) == b'/' {
                    exec = false;
                }
                if quoted && c == self.in_string {
                    self.in_string = 0;
                } else if !self.ml_comment && !quoted && matches!(c, b'\'' | b'"' | b'`') {
                    self.in_string = c;
                }
                if !self.ml_comment || self.preserve {
                    // A multi-byte character is copied before this is looked at.
                    if need_space && !space(c) && c.is_ascii() {
                        out.push(b' ');
                    }
                    need_space = false;
                    out.push(c);
                }
            }
            pos += 1;
        }
        if out.is_empty() && self.buffer.is_empty() {
            return;
        }
        if !is_delimiter_command(&out, self.family) || self.in_string != 0 || self.ml_comment {
            out.push(b'\n');
        }
        if !self.ml_comment || self.preserve {
            self.buffer.append(&mut out);
        }
    }
}
