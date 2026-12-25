//! Sizes, ages and times in the words pages use.

/// `12 KB`, `3.4 MB`. A negative value is shown as unknown.
pub(crate) fn size(bytes: Option<i64>) -> String {
    let Some(bytes) = bytes.filter(|bytes| *bytes >= 0) else {
        return "not known".to_owned();
    };
    let units = ["bytes", "KB", "MB", "GB", "TB"];
    let (mut whole, mut tenths, mut unit) = (bytes.unsigned_abs(), 0, 0);
    while whole >= 1024 && unit + 1 < units.len() {
        tenths = (whole % 1024) * 10 / 1024;
        whole /= 1024;
        unit += 1;
    }
    if unit == 0 || whole >= 10 {
        format!("{whole} {}", units[unit])
    } else {
        format!("{whole}.{tenths} {}", units[unit])
    }
}

/// How long ago `then` was: `just now`, `5 min ago`, `3 h ago`, `2 days ago`.
pub(crate) fn age(now: i64, then: i64) -> String {
    match now.saturating_sub(then) {
        i64::MIN..60 => "just now".to_owned(),
        s @ 60..3_600 => format!("{} min ago", s / 60),
        s @ 3_600..172_800 => format!("{} h ago", s / 3_600),
        s => format!("{} days ago", s / 86_400),
    }
}

/// `2026-12-25 06:21` of a stored `2026-12-25T06:21:20.942281`. The zone is the application's, so
/// none is named. Anything else is returned as it is.
pub(crate) fn minute(stored: &str) -> String {
    match (stored.get(..10), stored.get(10..11), stored.get(11..16)) {
        (Some(day), Some("T" | " "), Some(time)) => format!("{day} {time}"),
        _ => stored.to_owned(),
    }
}

/// `2026-12-25 06:21 UTC`.
pub(crate) fn time(unix: i64) -> String {
    let (days, seconds) = (unix.div_euclid(86_400), unix.rem_euclid(86_400));
    // Howard Hinnant's civil-from-days, on years that start in March.
    let z = days.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        seconds / 3_600,
        seconds / 60 % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_time_is_shown_to_the_minute() {
        assert_eq!(minute("2026-12-25T06:32:20.942281"), "2026-12-25 06:32");
        assert_eq!(minute("2026-12-25 06:32:20"), "2026-12-25 06:32");
        assert_eq!(minute("soon"), "soon");
        assert_eq!(
            minute("2026-12-2\u{e9}T06:32:20"),
            "2026-12-2\u{e9}T06:32:20"
        );
    }

    #[test]
    fn values_read_as_an_operator_expects() {
        assert_eq!(size(Some(512)), "512 bytes");
        assert_eq!(size(Some(1_536)), "1.5 KB");
        assert_eq!(size(Some(20 * 1024 * 1024)), "20 MB");
        assert_eq!(size(None), "not known");
        assert_eq!(age(100, 100), "just now");
        assert_eq!(age(400, 100), "5 min ago");
        assert_eq!(age(10_900, 100), "3 h ago");
        assert_eq!(age(300_000, 100), "3 days ago");
        assert_eq!(time(0), "1970-01-01 00:00 UTC");
        assert_eq!(time(1_700_000_000), "2023-11-14 22:13 UTC");
    }
}
