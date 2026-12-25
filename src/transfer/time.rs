//! Dates and times as text. Sessions are UTC.
//!
//! Canonical forms: `YYYY-MM-DD`, `[-]HH:MM:SS[.f]` and `YYYY-MM-DD HH:MM:SS[.f]`, with no
//! trailing zeros in the fraction. PostgreSQL's `infinity`, ` BC` dates and years above 9999 keep
//! their own form, which [`is_postgres_only`] recognises.

use super::family::ValueProblem;

/// The longest MySQL `TIME`, in hours.
const MAX_HOURS: u32 = 838;
/// 0001-01-01 and 9999-12-31, in days since 1970-01-01.
pub(super) const FIRST_DAY: i64 = -719_162;
pub(super) const LAST_DAY: i64 = 2_932_896;

struct Scan<'a>(&'a str);

impl<'a> Scan<'a> {
    fn eat(&mut self, byte: u8) -> bool {
        let found = self.0.as_bytes().first() == Some(&byte);
        if found {
            self.0 = &self.0[1..];
        }
        found
    }

    fn digits(&mut self) -> &'a str {
        let text = self.0;
        let count = text.bytes().take_while(u8::is_ascii_digit).count();
        let (digits, rest) = text.split_at(count);
        self.0 = rest;
        digits
    }

    /// A number of `min` to `max` digits; `max` is at most 9.
    fn number(&mut self, min: usize, max: usize) -> Option<(u32, usize)> {
        let digits = self.digits();
        if digits.len() < min || digits.len() > max {
            return None;
        }
        Some((digits.parse().ok()?, digits.len()))
    }

    fn two(&mut self) -> Option<u32> {
        self.number(2, 2).map(|(value, _)| value)
    }
}

struct Day {
    year: u32,
    month: u32,
    day: u32,
}

impl Day {
    fn scan(scan: &mut Scan<'_>) -> Option<Self> {
        let (year, width) = scan.number(4, 7)?;
        if width > 4 && year < 10_000 {
            return None;
        }
        let month = scan.eat(b'-').then(|| scan.two())??;
        let day = scan.eat(b'-').then(|| scan.two())??;
        Some(Self { year, month, day })
    }

    fn canonical(&self, bc: bool) -> Result<String, ValueProblem> {
        if self.month == 0 || self.day == 0 {
            return Err(ValueProblem::ZeroDate);
        }
        // 1 BC is the astronomical year 0.
        let year = if bc {
            1 - i64::from(self.year)
        } else {
            i64::from(self.year)
        };
        if self.year == 0 || self.month > 12 || self.day > days_in_month(year, self.month) {
            return Err(ValueProblem::InvalidDate);
        }
        Ok(format!(
            "{:04}-{:02}-{:02}",
            self.year, self.month, self.day
        ))
    }
}

pub(super) fn days_in_month(year: i64, month: u32) -> u32 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

struct Clock<'a> {
    hours: u32,
    hour_width: usize,
    minutes: u32,
    seconds: u32,
    fraction: &'a str,
}

impl<'a> Clock<'a> {
    fn scan(scan: &mut Scan<'a>) -> Option<Self> {
        let (hours, hour_width) = scan.number(2, 3)?;
        if hour_width == 3 && hours < 100 {
            return None;
        }
        let minutes = scan.eat(b':').then(|| scan.two())??;
        let seconds = scan.eat(b':').then(|| scan.two())??;
        let mut fraction = "";
        if scan.eat(b'.') {
            fraction = scan.digits();
            if fraction.is_empty() || fraction.len() > 9 {
                return None;
            }
        }
        Some(Self {
            hours,
            hour_width,
            minutes,
            seconds,
            fraction: fraction.trim_end_matches('0'),
        })
    }

    fn canonical(&self) -> Result<String, ValueProblem> {
        if self.hours > MAX_HOURS || self.minutes > 59 || self.seconds > 59 {
            return Err(ValueProblem::InvalidTime);
        }
        let mut text = format!("{:02}:{:02}:{:02}", self.hours, self.minutes, self.seconds);
        if !self.fraction.is_empty() {
            text.push('.');
            text.push_str(self.fraction);
        }
        Ok(text)
    }
}

pub(super) fn date(text: &str) -> Result<String, ValueProblem> {
    if matches!(text, "infinity" | "-infinity") {
        return Ok(text.to_owned());
    }
    let mut scan = Scan(text);
    let day = Day::scan(&mut scan).ok_or(ValueProblem::InvalidDate)?;
    let (bc, rest) = match scan.0 {
        " BC" => (true, " BC"),
        "" => (false, ""),
        _ => return Err(ValueProblem::InvalidDate),
    };
    Ok(day.canonical(bc)? + rest)
}

/// A time of day, or a MySQL `TIME` from `-838:59:59` to `838:59:59`.
pub(super) fn time(text: &str) -> Result<String, ValueProblem> {
    let mut scan = Scan(text);
    let negative = scan.eat(b'-');
    let clock = Clock::scan(&mut scan).ok_or(ValueProblem::InvalidTime)?;
    if !scan.0.is_empty() {
        return Err(ValueProblem::InvalidTime);
    }
    let canonical = clock.canonical()?;
    if negative && canonical != "00:00:00" {
        Ok(format!("-{canonical}"))
    } else {
        Ok(canonical)
    }
}

/// `Z`, `+00`, `+00:00` and the like. Another offset would move the instant.
fn utc_offset(scan: &mut Scan<'_>) -> Result<(), ValueProblem> {
    if scan.eat(b'Z') || !(scan.eat(b'+') || scan.eat(b'-')) {
        return Ok(());
    }
    loop {
        if scan.two().ok_or(ValueProblem::InvalidDate)? != 0 {
            return Err(ValueProblem::NotUtc);
        }
        if !scan.eat(b':') {
            return Ok(());
        }
    }
}

/// A date and time, written with a space or a `T`.
pub(super) fn date_time(text: &str) -> Result<String, ValueProblem> {
    if matches!(text, "infinity" | "-infinity") {
        return Ok(text.to_owned());
    }
    let mut scan = Scan(text);
    let day = Day::scan(&mut scan).ok_or(ValueProblem::InvalidDate)?;
    if !(scan.eat(b' ') || scan.eat(b'T')) {
        return Err(ValueProblem::InvalidDate);
    }
    let clock = Clock::scan(&mut scan).ok_or(ValueProblem::InvalidTime)?;
    if clock.hour_width != 2 || clock.hours > 23 {
        return Err(ValueProblem::InvalidTime);
    }
    utc_offset(&mut scan)?;
    let (bc, rest) = match scan.0 {
        " BC" => (true, " BC"),
        "" => (false, ""),
        _ => return Err(ValueProblem::InvalidDate),
    };
    let date = day.canonical(bc)?;
    Ok(format!("{date} {}{rest}", clock.canonical()?))
}

/// The date and time of integer Unix seconds, within the years 0001 to 9999.
pub(super) fn from_unix(seconds: i64) -> Result<String, ValueProblem> {
    let days = seconds.div_euclid(86_400);
    if !(FIRST_DAY..=LAST_DAY).contains(&days) {
        return Err(ValueProblem::InvalidDate);
    }
    let (year, month, day) = civil(days);
    let rest = seconds.rem_euclid(86_400);
    Ok(format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rest / 3_600,
        rest / 60 % 60,
        rest % 60
    ))
}

/// Year, month and day of a day number (Howard Hinnant's `civil_from_days`).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// Whether a canonical date or date and time is one only PostgreSQL holds.
pub(super) fn is_postgres_only(canonical: &str) -> bool {
    canonical.ends_with("infinity")
        || canonical.ends_with(" BC")
        || canonical.find('-').is_some_and(|at| at > 4)
}

/// Whether a canonical time is from 00:00 to below 24:00.
pub(super) fn is_time_of_day(canonical: &str) -> bool {
    canonical.as_bytes().get(2) == Some(&b':') && canonical.get(..2).is_some_and(|h| h < "24")
}

/// The fractional second digits a canonical time or date and time needs.
pub(super) fn fraction_digits(canonical: &str) -> usize {
    canonical.split_once('.').map_or(0, |(_, rest)| {
        rest.bytes().take_while(u8::is_ascii_digit).count()
    })
}

/// A canonical time as the framework writes it to SQLite: 3, 6 or 9 fractional digits.
pub(super) fn sqlite_time(canonical: &str) -> String {
    match canonical.split_once('.') {
        None => canonical.to_owned(),
        Some((whole, fraction)) => {
            let width = fraction.len().div_ceil(3) * 3;
            format!("{whole}.{fraction:0<width$}")
        }
    }
}

/// A canonical date and time in the form of a framework `Timestamp`.
pub(super) fn sqlite_date_time(canonical: &str) -> Result<String, ValueProblem> {
    let (date, time) = canonical.split_once(' ').ok_or(ValueProblem::InvalidDate)?;
    Ok(format!("{date}T{}+00:00", sqlite_time(time)))
}
