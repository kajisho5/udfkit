//! The one date every structure of an image is stamped with (Python: a
//! `datetime.datetime`, naive = UTC, or aware with a UTC offset).

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub microsecond: u32,
    /// The UTC offset in seconds; `None` for a naive date, taken as UTC.
    pub offset: Option<i32>,
}

impl Date {
    /// A date in UTC (an aware date with offset 0).
    pub fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Date {
        Date { year, month, day, hour, minute, second, microsecond: 0, offset: Some(0) }
    }

    /// Now, in UTC, to the second: what the Python package uses when no
    /// date is given (`datetime.now(timezone.utc).replace(microsecond=0)`).
    pub fn now_utc() -> Date {
        let secs = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => -(e.duration().as_secs() as i64) - 1,
        };
        from_epoch_seconds(secs, 0, Some(0))
    }

    /// `datetime.fromisoformat` for `YYYY-MM-DD[(T| )HH:MM[:SS[.ffffff]]][Z|(+|-)HH:MM[:SS]]`.
    pub fn parse(s: &str) -> Option<Date> {
        let b = s.as_bytes();
        let num = |r: std::ops::Range<usize>| -> Option<u32> {
            let t = b.get(r)?;
            if t.is_empty() || !t.iter().all(u8::is_ascii_digit) {
                return None;
            }
            std::str::from_utf8(t).ok()?.parse().ok()
        };
        if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
            return None;
        }
        let mut d = Date {
            year: num(0..4)? as i32,
            month: num(5..7)?,
            day: num(8..10)?,
            hour: 0,
            minute: 0,
            second: 0,
            microsecond: 0,
            offset: None,
        };
        let mut i = 10;
        if i < b.len() && (b[i] == b'T' || b[i] == b' ') {
            d.hour = num(i + 1..i + 3)?;
            if b.get(i + 3) != Some(&b':') {
                return None;
            }
            d.minute = num(i + 4..i + 6)?;
            i += 6;
            if b.get(i) == Some(&b':') {
                d.second = num(i + 1..i + 3)?;
                i += 3;
                if b.get(i) == Some(&b'.') {
                    let start = i + 1;
                    let mut end = start;
                    while end < b.len() && b[end].is_ascii_digit() {
                        end += 1;
                    }
                    if end == start || end - start > 6 {
                        return None;
                    }
                    let digits = num(start..end)?;
                    d.microsecond = digits * 10u32.pow(6 - (end - start) as u32);
                    i = end;
                }
            }
        }
        if i < b.len() {
            if b[i] == b'Z' && i + 1 == b.len() {
                d.offset = Some(0);
            } else if b[i] == b'+' || b[i] == b'-' {
                let sign = if b[i] == b'-' { -1 } else { 1 };
                let h = num(i + 1..i + 3)? as i32;
                if b.get(i + 3) != Some(&b':') {
                    return None;
                }
                let m = num(i + 4..i + 6)? as i32;
                let mut sec = 0;
                let mut end = i + 6;
                if b.get(end) == Some(&b':') {
                    sec = num(end + 1..end + 3)? as i32;
                    end += 3;
                }
                if end != b.len() || h > 23 || m > 59 || sec > 59 {
                    return None;
                }
                d.offset = Some(sign * (h * 3600 + m * 60 + sec));
            } else {
                return None;
            }
        }
        let valid = (1..=9999).contains(&d.year)
            && (1..=12).contains(&d.month)
            && d.day >= 1
            && d.day <= days_in_month(d.year, d.month)
            && d.hour < 24
            && d.minute < 60
            && d.second < 60;
        valid.then_some(d)
    }

    /// (local time without zone, its UTC offset in minutes), as the ISO 9660
    /// and UDF timestamps store them: a naive date is UTC; an offset that is
    /// not a whole number of quarter hours is converted to UTC.
    pub fn local(&self) -> (Date, i32) {
        match self.offset {
            None => (*self, 0),
            Some(off) if off.rem_euclid(900) != 0 => {
                let secs = self.local_seconds() - off as i64;
                (from_epoch_seconds(secs, self.microsecond, None), 0)
            }
            Some(off) => (Date { offset: None, ..*self }, off.div_euclid(60)),
        }
    }

    /// `int(date.timestamp())` (a naive date taken as UTC).
    pub fn timestamp(&self) -> i64 {
        let secs = self.local_seconds() - self.offset.unwrap_or(0) as i64;
        let us = secs as i128 * 1_000_000 + self.microsecond as i128;
        ((us as f64) / 1e6).trunc() as i64
    }

    fn local_seconds(&self) -> i64 {
        days_from_civil(self.year as i64, self.month, self.day) * 86400
            + (self.hour * 3600 + self.minute * 60 + self.second) as i64
    }
}

impl fmt::Display for Date {
    /// Python's `str(datetime)`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02} {:02}:{:02}:{:02}", self.year, self.month, self.day,
               self.hour, self.minute, self.second)?;
        if self.microsecond != 0 {
            write!(f, ".{:06}", self.microsecond)?;
        }
        if let Some(off) = self.offset {
            let sign = if off < 0 { '-' } else { '+' };
            let a = off.unsigned_abs();
            write!(f, "{sign}{:02}:{:02}", a / 3600, a / 60 % 60)?;
            if a % 60 != 0 {
                write!(f, ":{:02}", a % 60)?;
            }
        }
        Ok(())
    }
}

fn is_leap(y: i32) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if is_leap(y) => 29,
        _ => 28,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn from_epoch_seconds(secs: i64, microsecond: u32, offset: Option<i32>) -> Date {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400) as u32;
    let (y, m, d) = civil_from_days(days);
    Date {
        year: y as i32,
        month: m,
        day: d,
        hour: rem / 3600,
        minute: rem / 60 % 60,
        second: rem % 60,
        microsecond,
        offset,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps() {
        assert_eq!(Date::utc(1970, 1, 1, 0, 0, 0).timestamp(), 0);
        assert_eq!(Date::utc(2026, 10, 10, 14, 4, 59).timestamp(), 1791641099);
        let jst = Date { offset: Some(9 * 3600), ..Date::utc(2026, 1, 2, 3, 4, 5) };
        assert_eq!(jst.timestamp(), 1767290645);
        let before = Date { microsecond: 500000, ..Date::utc(1969, 12, 31, 23, 59, 59) };
        assert_eq!(before.timestamp(), 0); // -0.5 truncates towards zero, as int() does
    }

    #[test]
    fn local_time() {
        let odd = Date { offset: Some(5 * 60), ..Date::utc(2026, 1, 1, 0, 2, 0) };
        let (t, off) = odd.local();
        assert_eq!((t.year, t.month, t.day, t.hour, t.minute, off), (2025, 12, 31, 23, 57, 0));
        let est = Date { offset: Some(-5 * 3600), ..Date::utc(2026, 1, 1, 0, 0, 0) };
        assert_eq!(est.local().1, -300);
    }

    #[test]
    fn parse_and_display() {
        let d = Date::parse("2026-10-10T14:04:59+00:00").unwrap();
        assert_eq!(d, Date::utc(2026, 10, 10, 14, 4, 59));
        assert_eq!(d.to_string(), "2026-10-10 14:04:59+00:00");
        let d = Date::parse("2026-01-02 03:04:05.6789-05:30").unwrap();
        assert_eq!((d.microsecond, d.offset), (678900, Some(-(5 * 3600 + 1800))));
        assert_eq!(d.to_string(), "2026-01-02 03:04:05.678900-05:30");
        assert_eq!(Date::parse("2026-02-30"), None);
        assert_eq!(Date::parse("2024-02-29").unwrap().offset, None);
    }
}
