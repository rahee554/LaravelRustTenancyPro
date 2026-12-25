//! Countable domains are checked whole. Floats are not countable in a test's time, so they are
//! checked on a stated partition.

use super::super::canonical::canonical;
use super::super::cell::Cell;
use super::super::decimal;
use super::super::family::{Canon, ValueProblem as P};
use super::support::*;

/// Every `u8`, `i8`, `u16` and `i16` value, into every integer width of every engine.
#[test]
fn every_8_and_16_bit_integer() {
    let mut pairs = Vec::new();
    for to in ENGINES {
        for bytes in [1_u8, 2, 3, 4, 8] {
            for unsigned in [false, true] {
                pairs.push((to, bytes, unsigned, pair(MY, BIG, to, int(bytes, unsigned))));
            }
        }
    }
    for value in -32_768_i64..=65_535 {
        for (to, bytes, unsigned, pair) in &pairs {
            let bits = u32::from(*bytes) * 8;
            let (low, high) = if *unsigned {
                (0, (1_i128 << bits) - 1)
            } else {
                (-(1_i128 << (bits - 1)), (1_i128 << (bits - 1)) - 1)
            };
            let fits = *to == LITE || (low..=high).contains(&i128::from(value));
            let got = run(pair, &Cell::Int(value));
            if fits {
                assert_eq!(got, Ok((Cell::Int(value), Cell::Int(value))));
            } else {
                assert_eq!(got, Err(P::OutOfRange));
            }
        }
    }
}

/// The edges of every width, one below, at and above.
#[test]
fn integer_range_edges() {
    for bytes in [1_u8, 2, 3, 4, 8] {
        for unsigned in [false, true] {
            let pair = pair(MY, BIG, MY, int(bytes, unsigned));
            let bits = u32::from(bytes) * 8;
            let (low, high) = if unsigned {
                (0, (1_i128 << bits) - 1)
            } else {
                (-(1_i128 << (bits - 1)), (1_i128 << (bits - 1)) - 1)
            };
            for edge in [low, high] {
                for value in [edge - 1, edge, edge + 1] {
                    let cell = i64::try_from(value)
                        .map(Cell::Int)
                        .or_else(|_| u64::try_from(value).map(Cell::UInt));
                    let Ok(cell) = cell else { continue };
                    assert_eq!(run(&pair, &cell).is_ok(), (low..=high).contains(&value));
                }
            }
        }
    }
}

/// The value of a short decimal in millionths, or `None` when it is not `-?d+(.d+)?`.
fn millionths(text: &str) -> Option<i64> {
    let body = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = match body.split_once('.') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (body, ""),
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(fraction) {
        return None;
    }
    let value: i64 = format!("{whole}{fraction:0<6}").parse().ok()?;
    Some(if text.starts_with('-') { -value } else { value })
}

/// Every string of up to 6 characters over the digits, `.` and `-`: 3,257,437 strings.
#[test]
fn every_short_decimal_string() {
    fn walk(text: &mut String, left: usize) {
        match (decimal::parse(text), millionths(text)) {
            (Ok(canonical), Some(value)) => {
                assert_eq!(millionths(&canonical), Some(value), "value of {text}");
                assert_eq!(decimal::parse(&canonical).as_ref(), Ok(&canonical));
                assert!(!canonical.contains('.') || !canonical.ends_with('0'));
                assert!(canonical != "-0" && !canonical.starts_with("00"));
                // And through a SQLite numeric column.
                let bound = decimal::to_sqlite(&canonical).expect("few digits");
                let back = canonical_of(&bound);
                assert_eq!(back, Cell::Text(canonical));
            }
            (Err(_), None) => {}
            (got, expected) => panic!("{text:?}: {got:?}, expected {expected:?}"),
        }
        if left == 0 {
            return;
        }
        for c in "0123456789.-".chars() {
            text.push(c);
            walk(text, left - 1);
            text.pop();
        }
    }
    fn canonical_of(cell: &Cell) -> Cell {
        canonical(Canon::Decimal, cell).expect("reads back")
    }
    walk(&mut String::new(), 6);
}

/// Decimals of 1 to 15 digits at every power of ten from -30 to 30, through a SQLite float: the
/// digits are all nines, a one with a trailing one, and the counting sequence.
#[test]
fn fifteen_digits_survive_sqlite() {
    for count in 1..=15_usize {
        let nines = "9".repeat(count);
        let ends = format!("1{}1", "0".repeat(count.saturating_sub(2)));
        let counting: String = "123456789012345".chars().take(count).collect();
        for digits in [nines, ends, counting] {
            for exponent in -30_i32..=30 {
                let zeros = "0".repeat(exponent.unsigned_abs() as usize);
                let text = if exponent >= 0 {
                    format!("{digits}{zeros}")
                } else {
                    format!("0.{zeros}{digits}")
                };
                let canonical = decimal::parse(&text).expect("a decimal");
                let significant = digits.trim_end_matches('0').len();
                if significant > 15 {
                    continue;
                }
                let bound = decimal::to_sqlite(&canonical).expect("at most 15 digits");
                let back = match bound {
                    Cell::Int(value) => value.to_string(),
                    Cell::Real(value) => decimal::from_real(value).expect("reads back"),
                    other => panic!("bound {other:?}"),
                };
                assert_eq!(back, canonical);
            }
        }
    }
}

/// Partition: every sign and exponent of an `f64` (4096) with 9 mantissas at the edges and in
/// the middle; every upper half of an `f32` (65536) with 4 lower halves.
#[test]
fn floats_by_partition() {
    let full = (1_u64 << 52) - 1;
    let mantissas = [0, 1, 2, 1 << 28, 1 << 29, 1 << 51, full / 3, full - 1, full];
    let pg = pair(PG, DOUBLE, PG, DOUBLE);
    let lite = pair(PG, DOUBLE, LITE, DOUBLE);
    for high in 0..4096_u64 {
        for mantissa in mantissas {
            let value = f64::from_bits((high << 52) | mantissa);
            let (canonical, _) = run(&pg, &Cell::Real(value)).expect("PostgreSQL keeps all");
            let Cell::Real(kept) = canonical else {
                panic!("not a float")
            };
            if value == 0.0 {
                assert_eq!(kept.to_bits(), 0);
            } else if value.is_nan() {
                assert!(kept.is_nan());
            } else {
                assert_eq!(kept.to_bits(), value.to_bits());
            }
            assert_eq!(run(&lite, &Cell::Real(value)).is_ok(), value.is_finite());
        }
    }
    let single = pair(PG, SINGLE, MY, SINGLE);
    for high in 0..=u32::from(u16::MAX) {
        for low in [0_u32, 1, 0x8000, 0xffff] {
            let value = f32::from_bits((high << 16) | low);
            let got = run(&single, &Cell::Real(f64::from(value)));
            assert_eq!(got.is_ok(), value.is_finite());
        }
    }
}
