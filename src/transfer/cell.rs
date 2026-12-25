//! One database value, as it is read or bound.

use std::fmt;

use super::family::ValueProblem;

/// A value read from a source column or bound to a target column.
#[derive(Clone, PartialEq)]
pub(crate) enum Cell {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Real(f64),
    Text(String),
    Bytes(Vec<u8>),
}

/// The kind only: a cell holds tenant data, which must never reach a log.
impl fmt::Debug for Cell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Null => "Null",
            Self::Bool(_) => "Bool(..)",
            Self::Int(_) => "Int(..)",
            Self::UInt(_) => "UInt(..)",
            Self::Real(_) => "Real(..)",
            Self::Text(_) => "Text(..)",
            Self::Bytes(_) => "Bytes(..)",
        })
    }
}

impl Cell {
    /// The cell of one SQLite value, from the two columns the select list reads for it: `typeof(c)`
    /// and the value, where a `text` value was cast to a blob so that it is not decoded lossily.
    pub(crate) fn from_sqlite(type_of: &str, value: Self) -> Result<Self, ValueProblem> {
        match (type_of, value) {
            ("null", Self::Null) => Ok(Self::Null),
            ("integer", value @ Self::Int(_)) => Ok(value),
            ("real", value @ Self::Real(_)) => Ok(value),
            ("blob", value @ Self::Bytes(_)) => Ok(value),
            ("text", Self::Bytes(bytes)) => String::from_utf8(bytes)
                .map(Self::Text)
                .map_err(|_| ValueProblem::NotUtf8),
            _ => Err(ValueProblem::WrongType),
        }
    }
}
