//! Decimals as text. The canonical form has no exponent, no leading or trailing zeros and no
//! negative zero. No decimal or float type ever holds one, except the float SQLite itself uses.

use super::cell::Cell;
use super::family::ValueProblem;

/// The significant digits a 64-bit float always keeps.
const SQLITE_DIGITS: usize = 15;

/// Whether `canonical` is one of PostgreSQL's values that are not numbers.
pub(super) fn is_special(canonical: &str) -> bool {
    matches!(canonical, "NaN" | "Infinity" | "-Infinity")
}

/// The canonical form of `-?digits[.digits]`, `NaN`, `Infinity` or `-Infinity`. An exponent, a
/// `+`, spaces or a missing digit on either side of the point are refused.
pub(super) fn parse(text: &str) -> Result<String, ValueProblem> {
    if is_special(text) {
        return Ok(text.to_owned());
    }
    let (negative, body) = match text.strip_prefix('-') {
        Some(body) => (true, body),
        None => (false, text),
    };
    let (whole, fraction) = match body.split_once('.') {
        Some((whole, fraction)) if !fraction.is_empty() => (whole, fraction),
        Some(_) => return Err(ValueProblem::InvalidNumber),
        None => (body, ""),
    };
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(fraction) {
        return Err(ValueProblem::InvalidNumber);
    }
    let whole = whole.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    let mut out = String::with_capacity(text.len());
    if negative && !(whole.is_empty() && fraction.is_empty()) {
        out.push('-');
    }
    out.push_str(if whole.is_empty() { "0" } else { whole });
    if !fraction.is_empty() {
        out.push('.');
        out.push_str(fraction);
    }
    Ok(out)
}

/// Digits from the first to the last one that is not zero.
fn significant_digits(canonical: &str) -> usize {
    let digits: String = canonical.chars().filter(char::is_ascii_digit).collect();
    digits.trim_matches('0').len()
}

/// The decimal a SQLite `REAL` stands for: the shortest one that reads back as the same 64-bit
/// value, written without an exponent. Whether the target keeps all its digits is the target's
/// check.
pub(super) fn from_real(value: f64) -> Result<String, ValueProblem> {
    if !value.is_finite() {
        return Err(ValueProblem::NotFinite);
    }
    let text = format!("{value:e}");
    let (mantissa, exponent) = text.split_once('e').ok_or(ValueProblem::InvalidNumber)?;
    let exponent: i64 = exponent.parse().map_err(|_| ValueProblem::InvalidNumber)?;
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let length = digits.len() as i64;
    let point = exponent + 1;
    let zeros = |count: i64| "0".repeat(usize::try_from(count).unwrap_or(0));
    let plain = if point <= 0 {
        format!("0.{}{digits}", zeros(-point))
    } else if point >= length {
        format!("{digits}{}", zeros(point - length))
    } else {
        let (whole, fraction) = digits.split_at(point as usize);
        format!("{whole}.{fraction}")
    };
    parse(&if negative { format!("-{plain}") } else { plain })
}

/// What to bind in a SQLite `numeric` column: a signed 64-bit integer as it is, whatever its
/// number of digits, or else the float that reads back as exactly this decimal. More than 15
/// digits in a float would be lost, because the framework rounds to 15 when it reads. SQLite never
/// parses the text, so its rounding plays no part.
pub(super) fn to_sqlite(canonical: &str) -> Result<Cell, ValueProblem> {
    if is_special(canonical) {
        return Err(ValueProblem::NotFinite);
    }
    if let Ok(integer) = canonical.parse::<i64>() {
        return Ok(Cell::Int(integer));
    }
    if significant_digits(canonical) > SQLITE_DIGITS {
        return Err(ValueProblem::TooManyDigits);
    }
    let real: f64 = canonical.parse().map_err(|_| ValueProblem::InvalidNumber)?;
    // Underflow and overflow change the value.
    if !real.is_finite() || from_real(real)? != canonical {
        return Err(ValueProblem::TooManyDigits);
    }
    Ok(Cell::Real(real))
}

/// Whether a column of `precision` and `scale` holds `canonical` without rounding.
pub(super) fn fits(canonical: &str, precision: u32, scale: u32) -> bool {
    let body = canonical.trim_start_matches('-');
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    let whole = whole.trim_start_matches('0');
    fraction.len() as u64 <= u64::from(scale)
        && whole.len() as u64 <= u64::from(precision.saturating_sub(scale))
}
