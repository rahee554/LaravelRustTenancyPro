//! The number rules of the module documentation: nothing the target holds exactly is refused.
//!
//! `REAL` values are a stated partition of all bit patterns: every sign and exponent (4096) with
//! the mantissas of [`MANTISSAS`].

use super::super::cell::Cell;
use super::super::digest::TableDigest;
use super::super::family::{Canon, Family, ValueProblem as P};
use super::support::*;

const FULL: u64 = (1 << 52) - 1;
const MANTISSAS: [u64; 9] = [0, 1, 2, 1 << 28, 1 << 29, 1 << 51, FULL / 3, FULL - 1, FULL];

fn reals() -> impl Iterator<Item = f64> {
    (0..4096_u64).flat_map(|high| {
        MANTISSAS
            .iter()
            .map(move |mantissa| f64::from_bits((high << 52) | mantissa))
    })
}

fn bits(cell: &Cell) -> u64 {
    match cell {
        Cell::Real(value) => value.to_bits(),
        other => panic!("not a REAL: {other:?}"),
    }
}

#[test]
fn sqlite_to_sqlite_keeps_every_real_bit_for_bit() {
    let pairs: Vec<_> = [TINY, BIG, DEC, DOUBLE, SINGLE, TEXT, DATE, DT]
        .into_iter()
        .map(|family| pair(LITE, family, LITE, family))
        .collect();
    for value in reals() {
        for pair in &pairs {
            let got = run(pair, &Cell::Real(value));
            if value.is_nan() {
                assert_eq!(got, Err(P::NotFinite));
                continue;
            }
            let (canonical, bind) = got.expect("kept");
            assert_eq!(bits(&bind), value.to_bits());
            let counted = if value == 0.0 { 0 } else { value.to_bits() };
            assert_eq!(bits(&canonical), counted);
        }
    }
}

#[test]
fn sqlite_to_sqlite_keeps_integers_in_any_column() {
    for family in [TINY, BIG, DEC, DOUBLE, TEXT, DT, BIN, JSON] {
        let pair = pair(LITE, family, LITE, family);
        for value in [0, 2, -129, (1 << 53) + 1, i64::MIN, i64::MAX] {
            assert_eq!(
                run(&pair, &Cell::Int(value)),
                Ok((Cell::Int(value), Cell::Int(value)))
            );
        }
    }
}

#[test]
fn a_real_goes_to_a_double_column_with_no_digit_limit() {
    let pairs: Vec<_> = [MY, MARIA, PG]
        .into_iter()
        .map(|to| (to, pair(LITE, DOUBLE, to, DOUBLE)))
        .collect();
    for value in reals() {
        for (to, pair) in &pairs {
            let got = run(pair, &Cell::Real(value));
            if !value.is_finite() && *to != PG {
                assert_eq!(got, Err(P::NotFinite));
                continue;
            }
            let bind = bits(&got.expect("binary64 holds it").1);
            if value == 0.0 {
                assert_eq!(bind, 0);
            } else if value.is_nan() {
                assert!(f64::from_bits(bind).is_nan());
            } else {
                assert_eq!(bind, value.to_bits());
            }
        }
    }
}

/// Into an unconstrained `numeric` every finite `REAL` goes, as a decimal that is the same float.
#[test]
fn a_real_becomes_its_shortest_decimal() {
    let pair = pair(LITE, DEC, PG, DEC);
    for value in reals() {
        let got = run(&pair, &Cell::Real(value));
        if !value.is_finite() {
            assert_eq!(got, Err(P::NotFinite));
            continue;
        }
        let Cell::Text(decimal) = got.expect("a decimal").1 else {
            panic!("not text")
        };
        assert_eq!(decimal.parse::<f64>(), Ok(value), "{decimal}");
    }
}

#[test]
fn a_real_that_does_not_fit_the_decimal_column_is_refused() {
    let sum = Cell::Real(0.1 + 0.2);
    assert_eq!(
        run(&pair(LITE, DEC, PG, DEC), &sum).map(|r| r.1),
        Ok(text("0.30000000000000004"))
    );
    let money = Family::Decimal {
        limit: Some((10, 2)),
    };
    for to in [MY, MARIA, PG] {
        let pair = pair(LITE, DEC, to, money);
        assert_eq!(run(&pair, &sum), Err(P::Precision));
        assert_eq!(run(&pair, &Cell::Real(1e8)), Err(P::Precision));
        assert_eq!(
            run(&pair, &Cell::Real(12.34)).map(|r| r.1),
            Ok(text("12.34"))
        );
    }
}

#[test]
fn an_exact_integer_is_never_refused_for_its_digits() {
    let wide = Family::Decimal {
        limit: Some((65, 0)),
    };
    for value in [(1 << 53) + 1, i64::MIN, i64::MAX] {
        let digits = text(&value.to_string());
        let raw = Cell::Int(value);
        for (from, source) in [(LITE, DEC), (MY, BIG), (LITE, BIG)] {
            for to in [MY, MARIA, PG] {
                assert_eq!(
                    run(&pair(from, source, to, wide), &raw).map(|r| r.1),
                    Ok(digits.clone())
                );
                assert_eq!(
                    run(&pair(from, source, to, BIG), &raw).map(|r| r.1),
                    Ok(Cell::Int(value))
                );
            }
        }
        // And into SQLite, from a decimal or an integer column of another engine.
        for (source, raw) in [(DEC, digits.clone()), (BIG, Cell::Int(value))] {
            for target in [DEC, BIG] {
                assert_eq!(
                    run(&pair(MY, source, LITE, target), &raw).map(|r| r.1),
                    Ok(Cell::Int(value))
                );
            }
        }
    }
    let max = u64::MAX.to_string();
    assert_eq!(
        run(&pair(MY, UBIG, PG, DEC), &Cell::UInt(u64::MAX)).map(|r| r.1),
        Ok(text(&max))
    );
    let back = pair(PG, DEC, MY, UBIG);
    assert_eq!(
        run(&back, &text(&max)).map(|r| r.1),
        Ok(Cell::UInt(u64::MAX))
    );
    assert_eq!(
        run(&back, &text("18446744073709551616")),
        Err(P::OutOfRange)
    );
    assert_eq!(run(&back, &text("-1")), Err(P::OutOfRange));
    assert_eq!(run(&back, &text("1.5")), Err(P::Precision));
    assert_eq!(
        run(&pair(LITE, BIG, PG, DEC), &text("1")),
        Err(P::WrongType)
    );
}

#[test]
fn a_decimal_sqlite_would_change_is_refused() {
    let pair = pair(MY, DEC, LITE, DEC);
    for lossy in [
        "0.30000000000000004",
        "12345678901234567.5",
        "9223372036854775809",
    ] {
        assert_eq!(run(&pair, &text(lossy)), Err(P::TooManyDigits));
    }
}

#[test]
fn the_digest_tells_storage_classes_apart() {
    let digest = |value: &Cell| {
        let mut digest = TableDigest::default();
        digest.add(&[("v", Canon::Decimal, value)]);
        digest
    };
    let eight = Cell::Real(f64::from_bits(u64::from_be_bytes(*b"12345678")));
    for (a, b) in [
        (Cell::Int(5), text("5")),
        (Cell::Int(12_345_678), eight.clone()),
        (text("12345678"), eight),
    ] {
        assert_ne!(digest(&a), digest(&b));
    }
}
