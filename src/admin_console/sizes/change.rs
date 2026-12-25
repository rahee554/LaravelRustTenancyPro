//! The arithmetic and words of sizes: nothing here reads a database.

use std::cmp::Ordering;

use crate::admin_console::format;

/// Seconds in a day.
const DAY: i64 = 86_400;

/// A size at a moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Point {
    pub(crate) bytes: i64,
    pub(crate) at: i64,
}

impl Point {
    pub(crate) fn of(bytes: Option<i64>, at: Option<i64>) -> Option<Self> {
        Some(Self {
            bytes: bytes?,
            at: at?,
        })
    }
}

/// The day, counted from 1970, UTC.
pub(crate) fn day(unix: i64) -> i64 {
    unix.div_euclid(DAY)
}

/// A size as the signed columns hold it; one too large stays the largest.
pub(crate) fn stored(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

/// `current - earlier`, `None` without an earlier size.
pub(crate) fn growth(current: Option<i64>, earlier: Option<Point>) -> Option<i64> {
    Some(current?.saturating_sub(earlier?.bytes))
}

/// `+1.5 MB since 2026-12-18 06:00 UTC`, `no change since ...`, `no earlier measurement`.
pub(crate) fn words(current: i64, earlier: Option<Point>) -> String {
    let Some(earlier) = earlier else {
        return "no earlier measurement".to_owned();
    };
    let since = format::time(earlier.at);
    match signed(current.saturating_sub(earlier.bytes)) {
        None => format!("no change since {since}"),
        Some(change) => format!("{change} since {since}"),
    }
}

/// `+12 KB` or `-3.0 MB`; `None` for no change.
pub(crate) fn signed(change: i64) -> Option<String> {
    let sign = match change.cmp(&0) {
        Ordering::Equal => return None,
        Ordering::Greater => '+',
        Ordering::Less => '-',
    };
    let size = i64::try_from(change.unsigned_abs()).unwrap_or(i64::MAX);
    Some(format!("{sign}{}", format::size(Some(size))))
}

/// Whether `bytes` is above the warning limit of `warn_mb`; 0 is no limit.
pub(crate) fn over(bytes: Option<i64>, warn_mb: u64) -> bool {
    let limit = stored(warn_mb.saturating_mul(1024 * 1024));
    warn_mb > 0 && bytes.is_some_and(|bytes| bytes > limit)
}

/// Largest first; a missing value is last.
pub(crate) fn largest_first(a: Option<i64>, b: Option<i64>) -> Ordering {
    // `None` is below every `Some`.
    b.cmp(&a)
}

/// Smallest first; a missing value is still last.
pub(crate) fn smallest_first(a: Option<i64>, b: Option<i64>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => b.is_some().cmp(&a.is_some()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(bytes: i64) -> Option<Point> {
        Some(Point { bytes, at: 0 })
    }

    #[test]
    fn changes_go_both_ways_and_need_an_earlier_size() {
        assert_eq!(signed(0), None);
        assert_eq!(signed(1_536).as_deref(), Some("+1.5 KB"));
        assert_eq!(signed(-1_536).as_deref(), Some("-1.5 KB"));
        assert!(words(10, at(2_058)).starts_with("-2.0 KB since 1970-01-01"));
        assert!(words(0, at(0)).starts_with("no change since"));
        assert_eq!(words(10, None), "no earlier measurement");
        assert_eq!(growth(Some(5), None), None);
        assert_eq!(growth(None, at(5)), None);
        assert_eq!(growth(Some(2), at(5)), Some(-3));
    }

    #[test]
    fn extremes_do_not_overflow() {
        assert_eq!(stored(u64::MAX), i64::MAX);
        assert_eq!(growth(Some(i64::MAX), at(i64::MIN)), Some(i64::MAX));
        assert_eq!(growth(Some(i64::MIN), at(i64::MAX)), Some(i64::MIN));
        assert!(signed(i64::MIN).is_some_and(|text| text.starts_with('-')));
        assert!(!over(Some(i64::MAX), u64::MAX));
    }

    #[test]
    fn the_limit_marks_only_what_is_above_it() {
        assert!(!over(Some(i64::MAX), 0), "0 is off");
        assert!(!over(None, 1));
        assert!(!over(Some(1024 * 1024), 1));
        assert!(over(Some(1024 * 1024 + 1), 1));
    }

    #[test]
    fn a_missing_value_sorts_last_both_ways() {
        let mut values = [None, Some(1), Some(3)];
        values.sort_by(|a, b| largest_first(*a, *b));
        assert_eq!(values, [Some(3), Some(1), None]);
        values.sort_by(|a, b| smallest_first(*a, *b));
        assert_eq!(values, [Some(1), Some(3), None]);
    }
}
