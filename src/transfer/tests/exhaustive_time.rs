//! Every day of the years 0001 to 9999, every second of a day and every microsecond of a second.

use super::super::cell::Cell;
use super::super::time;
use super::support::*;

/// 3,652,059 days, walked with a calendar of the test's own.
#[test]
fn every_day() {
    let mut day = time::FIRST_DAY;
    for year in 1..=9999_u32 {
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let february = if leap { 29 } else { 28 };
        let lengths = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        for (index, length) in lengths.into_iter().enumerate() {
            let month = index + 1;
            for number in 1..=length {
                let date = format!("{year:04}-{month:02}-{number:02}");
                assert_eq!(time::date(&date).as_ref(), Ok(&date));
                let midnight = format!("{date} 00:00:00");
                assert_eq!(time::from_unix(day * 86_400).as_ref(), Ok(&midnight));
                let stored = time::sqlite_date_time(&midnight).expect("a date and time");
                assert_eq!(time::date_time(&stored).as_ref(), Ok(&midnight));
                day += 1;
            }
            // The day after the month's last is no date.
            let past = format!("{year:04}-{month:02}-{:02}", length + 1);
            assert!(time::date(&past).is_err());
        }
    }
    assert_eq!(day, time::LAST_DAY + 1);
    assert!(time::from_unix(time::FIRST_DAY * 86_400 - 1).is_err());
    assert!(time::from_unix(day * 86_400).is_err());
    assert!(time::from_unix(i64::MIN).is_err());
    assert!(time::from_unix(i64::MAX).is_err());
}

#[test]
fn every_second_of_a_day() {
    let to_lite = pair(MY, TIME, LITE, TIME);
    let to_pg = pair(MY, TIME, PG, TIME);
    for second in 0..86_400_i64 {
        let clock = format!(
            "{:02}:{:02}:{:02}",
            second / 3_600,
            second / 60 % 60,
            second % 60
        );
        for pair in [&to_lite, &to_pg] {
            assert_eq!(run(pair, &text(&clock)), Ok((text(&clock), text(&clock))));
        }
        assert_eq!(time::from_unix(second), Ok(format!("1970-01-01 {clock}")));
    }
}

/// All 1,000,000 fractions, as MySQL writes them, into SQLite and back.
#[test]
fn every_microsecond() {
    let to_lite = pair(MY, DT, LITE, DT);
    for micros in 0..1_000_000_u32 {
        let raw = text(&format!("2024-02-29 23:59:59.{micros:06}"));
        let (value, bind) = run(&to_lite, &raw).expect("a date and time");
        let (Cell::Text(value), Cell::Text(bind)) = (value, bind) else {
            panic!("not text")
        };
        let kept = value.split_once('.').map_or("", |(_, f)| f);
        assert_eq!(format!("{kept:0<6}"), format!("{micros:06}"));
        let fraction = bind
            .strip_suffix("+00:00")
            .and_then(|b| b.split_once('.'))
            .map_or("", |(_, f)| f);
        assert!(fraction.len().is_multiple_of(3));
        assert_eq!(format!("{fraction:0<6}"), format!("{micros:06}"));
    }
}
