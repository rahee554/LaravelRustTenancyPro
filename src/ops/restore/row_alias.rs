//! Tells `NEW.col` and `OLD.col` in a trigger body from a database called `new` or `old`.
//!
//! Deny by default: `new.x` is a row reference only in the body of a `CREATE TRIGGER` (after
//! `FOR EACH ROW`), in an expression, right after an operator, `(`, `,` or a word in
//! [`EXPR_WORDS`]. In a table position (`INTO new.t`, `FROM a, new.t`, `UPDATE (a, new.t)`), as a
//! routine (`new.f(...)`), a sequence or a three-part name it is a database and is reported.
//!
//! The body is not parsed. A stack with one [`Clause`] per open parenthesis tells a list of tables
//! from a list of expressions. Two things would let a dump fool that, so both end the exemption
//! for the rest of the statement: a version comment that opens or closes inside the body (the
//! server skips the text of `/*!99999 ... */`), and a word glued to a number (`1.5from` is `1.5
//! FROM` for the server).

use super::tok::Tok;

/// Words an expression can follow directly, and a table, routine or sequence name cannot (outside
/// [`Clause::Tables`] and [`Clause::Never`]).
const EXPR_WORDS: [&str; 30] = [
    "set", "select", "distinct", "where", "having", "by", "on", "and", "or", "xor", "not", "if",
    "elseif", "while", "until", "case", "when", "then", "else", "return", "between", "like",
    "rlike", "regexp", "in", "div", "mod", "binary", "interval", "default",
];
/// Functions whose arguments use `FROM` (`TRIM(BOTH ' ' FROM NEW.a)`), and the words in them.
const FROM_FUNCS: [&str; 5] = ["trim", "extract", "substring", "substr", "mid"];
const FROM_WORDS: [&str; 5] = ["from", "for", "both", "leading", "trailing"];
/// MariaDB functions whose first argument is a sequence, not an expression.
const SEQUENCE_FUNCS: [&str; 3] = ["nextval", "lastval", "setval"];
const HEADER_END: [&str; 3] = ["for", "each", "row"];

/// What the names at one parenthesis level are.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Clause {
    Expr,
    /// The arguments of one of [`FROM_FUNCS`]: `FROM` does not start a table list.
    FromFunc,
    /// A list of tables, or the start of its next entry.
    Tables,
    /// An expression inside a list of tables (`ON a.x = NEW.y`): a comma goes back to the list.
    On,
    /// A statement that names objects (`DROP`, `CREATE`, `LOCK`, ...): no row reference until a
    /// `SELECT`.
    Never,
}

/// The previous token, as far as it matters.
enum Prev {
    Other,
    Word(String),
    Number,
    /// A dot; true after a number.
    Dot(bool),
    Operator,
    Open,
    Comma,
}

/// How far a name that looks like a row reference has been read.
enum Row {
    None,
    /// `NEW`
    Name(String),
    /// `NEW.`
    Dot(String),
    /// `NEW.col`: still a database if `(` or another dot follows.
    Col(String),
}

/// Follows the statement from the word `TRIGGER` on.
pub(super) struct RowAlias {
    /// The version comment that holds the word `TRIGGER` (see `Lexer::comment`).
    comment: u64,
    trusted: bool,
    /// How many words of [`HEADER_END`] were read.
    header: usize,
    levels: Vec<Clause>,
    prev: Prev,
    row: Row,
}

/// True for `12`, `5e3`, `5e` (of `5e-3`) and `0x1F`: nothing else is glued to the digits.
fn plain_number(word: &str) -> bool {
    if let Some(hex) = word.strip_prefix("0x") {
        return hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let (mantissa, exponent) = word.split_once('e').unwrap_or((word, ""));
    digits(mantissa) && digits(exponent)
}

impl RowAlias {
    pub(super) fn new(comment: u64) -> Self {
        Self {
            comment,
            trusted: true,
            header: 0,
            levels: vec![Clause::Expr],
            prev: Prev::Other,
            row: Row::None,
        }
    }

    /// True when the dot just read follows a row reference, not a database.
    pub(super) fn at_dot(&self) -> bool {
        matches!(self.row, Row::Dot(_))
    }

    /// Reads one token. Returns a name that was taken for a row reference and is a database.
    pub(super) fn step(&mut self, tok: &Tok, comment: u64) -> Option<String> {
        self.trusted &= comment == self.comment;
        let trusted = self.trusted;
        let name = matches!(tok, Tok::Word(_) | Tok::Quoted(_));
        let mut database = None;
        self.row = match (std::mem::replace(&mut self.row, Row::None), tok) {
            (Row::Name(n), Tok::Punct(b'.')) if trusted => Row::Dot(n),
            (Row::Dot(n), _) if trusted && name => Row::Col(n),
            (Row::Dot(n), _) | (Row::Col(n), Tok::Punct(b'(' | b'.')) => {
                database = Some(n);
                Row::None
            }
            (Row::Col(n), _) if !trusted => {
                database = Some(n);
                Row::None
            }
            _ => Row::None,
        };
        match tok {
            _ if !trusted => {}
            Tok::Word(w) => self.word(w),
            Tok::Punct(p) => self.punct(*p),
            Tok::Quoted(_) | Tok::Str { .. } => self.other(),
        }
        database
    }

    fn other(&mut self) {
        self.prev = Prev::Other;
        if !self.in_body() {
            self.header = 0;
        }
    }

    fn in_body(&self) -> bool {
        self.header == HEADER_END.len()
    }

    fn clause(&self) -> Clause {
        self.levels.last().copied().unwrap_or(Clause::Never)
    }

    fn set_clause(&mut self, clause: Clause) {
        if let Some(top) = self.levels.last_mut() {
            *top = clause;
        }
    }

    fn after(&self, words: &[&str]) -> bool {
        matches!(&self.prev, Prev::Word(p) if words.contains(&p.as_str()))
    }

    fn word(&mut self, word: &str) {
        let lower = word.to_ascii_lowercase();
        let number = lower.starts_with(|c: char| c.is_ascii_digit());
        let column = matches!(self.row, Row::Col(_));
        let after_number = matches!(self.prev, Prev::Dot(true));
        if !column && ((number && !plain_number(&lower)) || (after_number && !number)) {
            self.trusted = false;
            return;
        }
        if number {
            self.other();
            self.prev = Prev::Number;
            return;
        }
        // A word after a dot is a name, even a reserved one.
        if matches!(self.prev, Prev::Dot(_)) {
            return self.other();
        }
        if !self.in_body() {
            let next = lower == HEADER_END[self.header];
            self.header = if next { self.header + 1 } else { 0 };
            self.prev = Prev::Other;
            return;
        }
        if matches!(lower.as_str(), "new" | "old") && self.in_expression() {
            self.row = Row::Name(word.to_owned());
        }
        self.keyword(&lower);
        self.prev = Prev::Word(lower);
    }

    fn in_expression(&self) -> bool {
        let clause = self.clause();
        let place = match self.prev {
            Prev::Operator | Prev::Open | Prev::Comma => true,
            _ => self.after(&EXPR_WORDS) || (clause == Clause::FromFunc && self.after(&FROM_WORDS)),
        };
        place && !matches!(clause, Clause::Tables | Clause::Never)
    }

    /// Only reserved words change the clause: any other word can be an alias (`FROM a value, b`).
    fn keyword(&mut self, word: &str) {
        // `NEXT VALUE FOR new.s` names a sequence.
        if word == "for" && self.after(&["value"]) {
            return self.set_clause(Clause::Never);
        }
        let next = match (word, self.clause()) {
            ("select", _) => Clause::Expr,
            ("drop" | "create" | "alter" | "table" | "lock" | "show", _) => Clause::Never,
            (_, Clause::Never | Clause::FromFunc) => return,
            ("from" | "join" | "update" | "delete", _) => Clause::Tables,
            ("straight_join", Clause::On) => Clause::Tables,
            ("on", Clause::Tables) => Clause::On,
            ("where" | "set" | "having", _) => Clause::Expr,
            // `IGNORE INDEX FOR ORDER BY (i)` is still inside the table list.
            ("order" | "group", _) if !self.after(&["for"]) => Clause::Expr,
            _ => return,
        };
        self.set_clause(next);
    }

    fn punct(&mut self, p: u8) {
        if p == b'.' {
            self.prev = Prev::Dot(matches!(self.prev, Prev::Number));
            return;
        }
        if !self.in_body() {
            return self.other();
        }
        self.prev = match p {
            b'(' | b'{' => {
                let inner = self.inner(p);
                self.levels.push(inner);
                Prev::Open
            }
            b')' | b'}' => {
                if self.levels.len() > 1 {
                    self.levels.pop();
                }
                Prev::Other
            }
            b';' => {
                self.levels = vec![Clause::Expr];
                Prev::Other
            }
            b',' => {
                if self.clause() == Clause::On {
                    self.set_clause(Clause::Tables);
                }
                Prev::Comma
            }
            // `a.*` in `DELETE a.* FROM` is not an operator.
            b'*' if matches!(self.prev, Prev::Dot(_)) => Prev::Other,
            _ if b"=<>!+-*/%&|^~".contains(&p) => {
                if self.clause() == Clause::Tables {
                    self.set_clause(Clause::On);
                }
                Prev::Operator
            }
            _ => Prev::Other,
        };
    }

    /// The clause inside the bracket that opens now.
    fn inner(&self, bracket: u8) -> Clause {
        match self.clause() {
            // `{ oj ... }` holds tables and mysqldump writes no other `{`.
            _ if bracket == b'{' => Clause::Never,
            Clause::Never => Clause::Never,
            Clause::Tables if !self.after(&["json_table"]) => Clause::Tables,
            _ if self.after(&SEQUENCE_FUNCS) => Clause::Never,
            _ if self.after(&FROM_FUNCS) => Clause::FromFunc,
            _ => Clause::Expr,
        }
    }
}
