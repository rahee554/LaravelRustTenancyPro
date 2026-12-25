//! B4 rows about dates and times.

use super::super::cell::Cell;
use super::super::encode::ZeroDates;
use super::super::family::{Family, ValueProblem as P};
use super::support::*;

#[test]
fn dates_and_times() {
    let instant = pair(MY, DT, PG, TS);
    assert_eq!(
        run(&instant, &text("2024-03-01 10:20:30.500000")),
        Ok((
            text("2024-03-01 10:20:30.5"),
            text("2024-03-01 10:20:30.5+00")
        ))
    );
    let wall = pair(PG, TS, MY, DT);
    assert_eq!(
        run(&wall, &text("2024-03-01 10:20:30+00")).map(|r| r.1),
        Ok(text("2024-03-01 10:20:30"))
    );
    assert_eq!(run(&wall, &text("2024-03-01 10:20:30+02")), Err(P::NotUtc));
    let coarse = pair(PG, DT, MY, Family::DateTime { digits: 3 });
    assert!(run(&coarse, &text("2024-03-01 10:20:30.123000")).is_ok());
    assert_eq!(
        run(&coarse, &text("2024-03-01 10:20:30.1234")),
        Err(P::Precision)
    );
    for (family, value) in [
        (DATE, "infinity"),
        (DATE, "-infinity"),
        (DATE, "0044-03-15 BC"),
        (DATE, "10000-01-01"),
        (DT, "infinity"),
        (DT, "0044-03-15 12:00:00 BC"),
        (TS, "0044-03-15 12:00:00+00 BC"),
    ] {
        assert!(run(&pair(PG, family, PG, family), &text(value)).is_ok());
        for to in [MY, MARIA, LITE] {
            assert_eq!(
                run(&pair(PG, family, to, family), &text(value)),
                Err(P::PostgresOnlyDate)
            );
        }
    }
}

#[test]
fn zero_dates() {
    for (family, value) in [
        (DATE, "0000-00-00"),
        (DATE, "2024-00-10"),
        (DATE, "2024-01-00"),
        (DT, "0000-00-00 00:00:00"),
    ] {
        let mut pair = pair(MY, family, PG, family);
        assert_eq!(
            pair.convert(&text(value), ZeroDates::Refuse),
            Err(P::ZeroDate)
        );
        assert_eq!(
            pair.convert(&text(value), ZeroDates::Null),
            Ok((Cell::Null, Cell::Null))
        );
        pair.target.nullable = false;
        assert_eq!(
            pair.convert(&text(value), ZeroDates::Null),
            Err(P::ZeroDate)
        );
    }
}

#[test]
fn mysql_time_outside_a_day() {
    for value in ["-01:00:00", "24:00:00", "838:59:59", "-838:59:59"] {
        assert!(run(&pair(MY, TIME, MARIA, TIME), &text(value)).is_ok());
        for to in [PG, LITE] {
            assert_eq!(
                run(&pair(MY, TIME, to, TIME), &text(value)),
                Err(P::InvalidTime)
            );
        }
    }
    for value in ["839:00:00", "12:60:00", "12:00:60", "1:00:00"] {
        assert_eq!(
            run(&pair(MY, TIME, MY, TIME), &text(value)),
            Err(P::InvalidTime)
        );
    }
    assert!(run(&pair(MY, TIME, PG, TIME), &text("23:59:59.999999")).is_ok());
}

#[test]
fn sqlite_date_and_time_form() {
    let to_lite = pair(MY, DT, LITE, DT);
    for (raw, bound) in [
        ("2024-03-01 10:20:30", "2024-03-01T10:20:30+00:00"),
        ("2024-03-01 10:20:30.5", "2024-03-01T10:20:30.500+00:00"),
        (
            "2024-03-01 10:20:30.0005",
            "2024-03-01T10:20:30.000500+00:00",
        ),
    ] {
        assert_eq!(run(&to_lite, &text(raw)).map(|r| r.1), Ok(text(bound)));
    }
    let from_lite = pair(LITE, DT, PG, DT);
    for raw in [
        text("2024-03-01T10:20:30+00:00"),
        text("2024-03-01 10:20:30"),
        text("2024-03-01T10:20:30Z"),
        Cell::Int(1_709_288_430),
    ] {
        assert_eq!(
            run(&from_lite, &raw).map(|r| r.0),
            Ok(text("2024-03-01 10:20:30"))
        );
    }
    assert_eq!(run(&from_lite, &Cell::Real(2_460_370.5)), Err(P::WrongType));
    // The same engine keeps what is stored.
    let kept = pair(LITE, DT, LITE, DT);
    for raw in [text("2024-03-01 10:20:30"), Cell::Int(0)] {
        assert_eq!(run(&kept, &raw).map(|r| r.1), Ok(raw.clone()));
    }
}
