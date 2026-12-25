//! The canonical form of a value and its bytes.

use super::cell::Cell;
use super::family::{Canon, ValueProblem};
use super::json::{Json, Numbers};
use super::{decimal, time};

/// The canonical form of `raw`. It is the same for every engine's spelling of one value, and
/// applying it again changes nothing.
pub(super) fn canonical(canon: Canon, raw: &Cell) -> Result<Cell, ValueProblem> {
    if matches!(raw, Cell::Null) {
        return Ok(Cell::Null);
    }
    match canon {
        Canon::Bool => match raw {
            Cell::Bool(value) => Ok(Cell::Int(i64::from(*value))),
            Cell::Int(value @ (0 | 1)) => Ok(Cell::Int(*value)),
            Cell::UInt(value @ (0 | 1)) => Ok(Cell::Int(i64::from(*value == 1))),
            Cell::Int(_) | Cell::UInt(_) => Err(ValueProblem::NotBoolean),
            _ => Err(ValueProblem::WrongType),
        },
        Canon::Integer => match raw {
            Cell::Int(value) => Ok(Cell::Int(*value)),
            Cell::UInt(value) => Ok(i64::try_from(*value).map_or(Cell::UInt(*value), Cell::Int)),
            _ => Err(ValueProblem::WrongType),
        },
        Canon::Decimal => match raw {
            Cell::Text(text) => decimal::parse(text).map(Cell::Text),
            Cell::Int(value) => Ok(Cell::Text(value.to_string())),
            Cell::UInt(value) => Ok(Cell::Text(value.to_string())),
            Cell::Real(value) => decimal::from_real(*value).map(Cell::Text),
            _ => Err(ValueProblem::WrongType),
        },
        Canon::Float => float(raw),
        Canon::Date => match raw {
            Cell::Text(text) => time::date(text).map(Cell::Text),
            _ => Err(ValueProblem::WrongType),
        },
        Canon::Time => match raw {
            Cell::Text(text) => time::time(text).map(Cell::Text),
            _ => Err(ValueProblem::WrongType),
        },
        Canon::DateTime => match raw {
            Cell::Text(text) => time::date_time(text).map(Cell::Text),
            Cell::Int(seconds) => time::from_unix(*seconds).map(Cell::Text),
            // A REAL is a Julian day, which is refused.
            _ => Err(ValueProblem::WrongType),
        },
        Canon::Json => {
            let text = match raw {
                Cell::Text(text) => text.clone(),
                Cell::Int(value) => value.to_string(),
                _ => return Err(ValueProblem::WrongType),
            };
            Json::parse(&text)?.render(Numbers::ByValue).map(Cell::Text)
        }
        Canon::Uuid => match raw {
            Cell::Text(text) => uuid(text).map(Cell::Text),
            _ => Err(ValueProblem::WrongType),
        },
        Canon::Enum => {
            let text = as_text(raw)?;
            if text.is_empty() {
                return Err(ValueProblem::EmptyEnum);
            }
            Ok(Cell::Text(text))
        }
        Canon::Char => Ok(Cell::Text(as_text(raw)?.trim_end_matches(' ').to_owned())),
        Canon::Text => as_text(raw).map(Cell::Text),
        Canon::Binary => match raw {
            Cell::Bytes(bytes) => Ok(Cell::Bytes(bytes.clone())),
            _ => Err(ValueProblem::WrongType),
        },
    }
}

/// An integer in a text column (SQLite) is taken as its text.
fn as_text(raw: &Cell) -> Result<String, ValueProblem> {
    match raw {
        Cell::Text(text) => Ok(text.clone()),
        Cell::Int(value) => Ok(value.to_string()),
        _ => Err(ValueProblem::WrongType),
    }
}

/// -0 is 0 and there is one NaN.
fn float(raw: &Cell) -> Result<Cell, ValueProblem> {
    let value = match raw {
        Cell::Real(value) => *value,
        Cell::Int(value) => {
            let real = *value as f64;
            if real as i128 != i128::from(*value) {
                return Err(ValueProblem::InexactFloat);
            }
            real
        }
        _ => return Err(ValueProblem::WrongType),
    };
    Ok(Cell::Real(if value.is_nan() {
        f64::NAN
    } else if value == 0.0 {
        0.0
    } else {
        value
    }))
}

/// Lower case with hyphens, from 36 characters with hyphens or 32 without.
fn uuid(text: &str) -> Result<String, ValueProblem> {
    let hyphens = [8, 13, 18, 23];
    let hyphenated = text.len() == 36;
    if !hyphenated && text.len() != 32 {
        return Err(ValueProblem::InvalidUuid);
    }
    let mut out = String::with_capacity(36);
    for (index, byte) in text.bytes().enumerate() {
        if hyphenated && hyphens.contains(&index) {
            if byte != b'-' {
                return Err(ValueProblem::InvalidUuid);
            }
            continue;
        }
        if !byte.is_ascii_hexdigit() {
            return Err(ValueProblem::InvalidUuid);
        }
        if hyphens.contains(&out.len()) {
            out.push('-');
        }
        out.push(char::from(byte.to_ascii_lowercase()));
    }
    Ok(out)
}

/// The bytes a canonical value contributes to its row: family tag, storage class, length, value.
/// `NULL` has a tag of its own, so it never equals an empty value. The class keeps a kept SQLite
/// integer or `REAL` apart from text with the same bytes.
pub(super) fn write_bytes(canon: Canon, value: &Cell, out: &mut Vec<u8>) {
    let tag: u8 = match canon {
        Canon::Bool => 1,
        Canon::Integer => 2,
        Canon::Decimal => 3,
        Canon::Float => 4,
        Canon::Date => 5,
        Canon::Time => 6,
        Canon::DateTime => 7,
        Canon::Json => 8,
        Canon::Uuid => 9,
        Canon::Enum => 10,
        Canon::Char => 11,
        Canon::Text => 12,
        Canon::Binary => 13,
    };
    let number;
    let bits;
    let (tag, payload): (u8, &[u8]) = match value {
        Cell::Null => (0, &[]),
        Cell::Bool(value) => (tag, if *value { b"1" } else { b"0" }),
        Cell::Int(value) => {
            number = value.to_string();
            (tag, number.as_bytes())
        }
        Cell::UInt(value) => {
            number = value.to_string();
            (tag, number.as_bytes())
        }
        Cell::Real(value) => {
            bits = value.to_bits().to_be_bytes();
            (tag, &bits)
        }
        Cell::Text(text) => (tag, text.as_bytes()),
        Cell::Bytes(bytes) => (tag, bytes),
    };
    let class: u8 = match value {
        Cell::Null => 0,
        Cell::Bool(_) => 1,
        Cell::Int(_) | Cell::UInt(_) => 2,
        Cell::Real(_) => 3,
        Cell::Text(_) => 4,
        Cell::Bytes(_) => 5,
    };
    out.push(tag);
    out.push(class);
    out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    out.extend_from_slice(payload);
}
