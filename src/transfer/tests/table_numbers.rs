//! B4 rows about numbers: one test per row of the table of ADR-0012.

use super::super::cell::Cell;
use super::super::family::{Family, ValueProblem as P};
use super::support::*;

#[test]
fn booleans() {
    let to_pg = pair(MY, TINY, PG, BOOL);
    for (raw, bound) in [(0, false), (1, true)] {
        assert_eq!(
            run(&to_pg, &Cell::Int(raw)),
            Ok((Cell::Int(raw), Cell::Bool(bound)))
        );
    }
    for raw in [-1, 2, 127] {
        assert_eq!(run(&to_pg, &Cell::Int(raw)), Err(P::NotBoolean));
    }
    let back = pair(PG, BOOL, MY, TINY);
    assert_eq!(
        run(&back, &Cell::Bool(true)),
        Ok((Cell::Int(1), Cell::Int(1)))
    );
    assert_eq!(
        run(&back, &Cell::Bool(false)),
        Ok((Cell::Int(0), Cell::Int(0)))
    );
}

#[test]
fn integers() {
    let max = i64::MAX as u64;
    for to in [PG, LITE] {
        let pair = pair(MY, UBIG, to, BIG);
        assert!(run(&pair, &Cell::UInt(max)).is_ok());
        assert_eq!(run(&pair, &Cell::UInt(max + 1)), Err(P::OutOfRange));
    }
    let same_kind = pair(MY, UBIG, MARIA, UBIG);
    assert_eq!(
        run(&same_kind, &Cell::UInt(u64::MAX)),
        Ok((Cell::UInt(u64::MAX), Cell::UInt(u64::MAX)))
    );
    assert_eq!(run(&same_kind, &Cell::Int(-1)), Err(P::OutOfRange));
}

#[test]
fn decimals() {
    let pair_pg = pair(MY, DEC, PG, DEC);
    for (raw, canonical) in [
        ("001.500", "1.5"),
        ("-0.000", "0"),
        ("100", "100"),
        ("-12.0", "-12"),
        (
            "123456789012345678901234567890.000000000000000000000000000001",
            "123456789012345678901234567890.000000000000000000000000000001",
        ),
    ] {
        assert_eq!(
            run(&pair_pg, &text(raw)),
            Ok((text(canonical), text(canonical)))
        );
    }
    let lite = pair(MY, DEC, LITE, DEC);
    assert_eq!(
        run(&lite, &text("12.50")).map(|r| r.1),
        Ok(Cell::Real(12.5))
    );
    assert_eq!(run(&lite, &text("7.00")).map(|r| r.1), Ok(Cell::Int(7)));
    assert!(run(&lite, &text("1234567.89012345")).is_ok());
    assert_eq!(
        run(&lite, &text("1234567.890123456")),
        Err(P::TooManyDigits)
    );
    // Text affinity keeps every digit.
    let affinity = pair(MY, DEC, LITE, TEXT);
    assert!(run(&affinity, &text("1234567.890123456")).is_ok());
    for special in ["NaN", "Infinity", "-Infinity"] {
        assert!(run(&pair(PG, DEC, PG, DEC), &text(special)).is_ok());
        for to in [MY, MARIA, LITE] {
            assert_eq!(
                run(&pair(PG, DEC, to, DEC), &text(special)),
                Err(P::NotFinite)
            );
        }
    }
    let narrow = pair(
        PG,
        DEC,
        MY,
        Family::Decimal {
            limit: Some((5, 2)),
        },
    );
    assert!(run(&narrow, &text("999.99")).is_ok());
    assert_eq!(run(&narrow, &text("1.001")), Err(P::Precision));
    assert_eq!(run(&narrow, &text("1000")), Err(P::Precision));
}

#[test]
fn floats() {
    let single = pair(PG, DOUBLE, MY, SINGLE);
    assert!(run(&single, &Cell::Real(1.5)).is_ok());
    assert_eq!(run(&single, &Cell::Real(0.1)), Err(P::InexactFloat));
    assert_eq!(run(&single, &Cell::Real(1e300)), Err(P::InexactFloat));
    let minus_zero = run(&single, &Cell::Real(-0.0)).expect("-0 is 0").0;
    assert!(same(&minus_zero, &Cell::Real(0.0)));
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(run(&pair(PG, DOUBLE, PG, DOUBLE), &Cell::Real(value)).is_ok());
        assert!(run(&pair(PG, DOUBLE, PG, SINGLE), &Cell::Real(value)).is_ok());
        for to in [MY, MARIA, LITE] {
            assert_eq!(
                run(&pair(PG, DOUBLE, to, DOUBLE), &Cell::Real(value)),
                Err(P::NotFinite)
            );
        }
    }
}

#[test]
fn auto_increment_ids_are_copied_as_they_are() {
    for from in ENGINES {
        for to in ENGINES {
            let pair = pair(from, BIG, to, BIG);
            for id in [0, 1, i64::MAX] {
                assert_eq!(
                    run(&pair, &Cell::Int(id)),
                    Ok((Cell::Int(id), Cell::Int(id)))
                );
            }
        }
    }
}
