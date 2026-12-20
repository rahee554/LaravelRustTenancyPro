//! The tokens and events the lexer produces.

/// Why the scanner refuses to go on.
pub(super) type Refuse = &'static str;

/// One token. String contents are kept up to 256 bytes (SET statements need them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Tok {
    /// A bare word: keyword, identifier or number.
    Word(String),
    /// A backtick-quoted identifier.
    Quoted(String),
    /// A `'...'` or `"..."` literal; `long` when the contents were cut.
    Str { text: String, long: bool },
    /// Any other single byte.
    Punct(u8),
}

impl Tok {
    /// True for a bare word equal to `kw`, ignoring case.
    pub(super) fn is(&self, kw: &str) -> bool {
        matches!(self, Self::Word(w) if w.eq_ignore_ascii_case(kw))
    }
}

pub(super) enum Event {
    Tok(Tok),
    /// The current statement ended.
    End,
    /// A `-- ` or `#` comment (text after the marker).
    Comment(String),
    /// `DELIMITER ;;` (true) or `DELIMITER ;` (false): a routine block starts or ends.
    Block(bool),
}
