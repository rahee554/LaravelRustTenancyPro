//! JSON kept exactly: numbers stay text, so nothing passes through a float.
//!
//! Object keys are sorted and, when a key repeats, the last one wins. [`Json::write`] writes
//! either the numbers as they were spelled (to bind) or by value (the canonical form, where
//! `1`, `1.0` and `10e-1` are the same number).

mod parse;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::family::ValueProblem;

/// Deeper documents are refused. MySQL itself stops at 100.
const MAX_DEPTH: usize = 256;
/// A larger exponent is refused; no engine holds such a number.
const MAX_EXPONENT: i64 = 1_000_000;

pub(super) enum Json {
    Null,
    Bool(bool),
    Number(String),
    Text(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Numbers {
    AsSpelled,
    ByValue,
}

impl Json {
    pub(super) fn parse(text: &str) -> Result<Self, ValueProblem> {
        parse::document(text)
    }

    pub(super) fn render(&self, numbers: Numbers) -> Result<String, ValueProblem> {
        let mut out = String::new();
        self.write(numbers, &mut out)?;
        Ok(out)
    }

    fn write(&self, numbers: Numbers, out: &mut String) -> Result<(), ValueProblem> {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Self::Number(raw) => match numbers {
                Numbers::AsSpelled => out.push_str(raw),
                Numbers::ByValue => out.push_str(&by_value(raw)?),
            },
            Self::Text(text) => write_text(text, out),
            Self::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.write(numbers, out)?;
                }
                out.push(']');
            }
            Self::Object(entries) => {
                out.push('{');
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    write_text(key, out);
                    out.push(':');
                    value.write(numbers, out)?;
                }
                out.push('}');
            }
        }
        Ok(())
    }

    /// Whether any string or key holds NUL, which `jsonb` cannot store.
    pub(super) fn holds_nul(&self) -> bool {
        match self {
            Self::Text(text) => text.contains('\0'),
            Self::Array(items) => items.iter().any(Self::holds_nul),
            Self::Object(entries) => entries
                .iter()
                .any(|(key, value)| key.contains('\0') || value.holds_nul()),
            Self::Null | Self::Bool(_) | Self::Number(_) => false,
        }
    }

    /// Whether MySQL, which stores a number as a 64-bit integer or a double, keeps every number.
    pub(super) fn fits_mysql(&self) -> bool {
        match self {
            Self::Number(raw) => mysql_keeps(raw),
            Self::Array(items) => items.iter().all(Self::fits_mysql),
            Self::Object(entries) => entries.values().all(Self::fits_mysql),
            Self::Null | Self::Bool(_) | Self::Text(_) => true,
        }
    }
}

fn mysql_keeps(raw: &str) -> bool {
    if raw.parse::<i64>().is_ok() || raw.parse::<u64>().is_ok() {
        return true;
    }
    let Ok(double) = raw.parse::<f64>() else {
        return false;
    };
    double.is_finite() && by_value(&format!("{double:e}")).ok() == by_value(raw).ok()
}

/// The number as `[-]digits[e<exponent>]`, with no zero at either end of the digits.
fn by_value(raw: &str) -> Result<String, ValueProblem> {
    let (negative, body) = match raw.strip_prefix('-') {
        Some(body) => (true, body),
        None => (false, raw),
    };
    let (mantissa, exponent) = body.split_once(['e', 'E']).unwrap_or((body, "0"));
    let exponent: i64 = exponent.parse().map_err(|_| ValueProblem::InvalidJson)?;
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    let digits = digits.trim_start_matches('0');
    let kept = digits.trim_end_matches('0');
    if kept.is_empty() {
        return Ok("0".to_owned());
    }
    let exponent = exponent
        .checked_sub(fraction.len() as i64)
        .and_then(|e| e.checked_add((digits.len() - kept.len()) as i64))
        .filter(|e| (-MAX_EXPONENT..=MAX_EXPONENT).contains(e))
        .ok_or(ValueProblem::InvalidJson)?;
    let sign = if negative { "-" } else { "" };
    Ok(if exponent == 0 {
        format!("{sign}{kept}")
    } else {
        format!("{sign}{kept}e{exponent}")
    })
}

fn write_text(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => {
                // Writing to a String cannot fail.
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
