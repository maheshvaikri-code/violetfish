//! RFC 3339 times, as the records carry them, without a date crate.

use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch, by the system clock.
pub fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_millis()).unwrap_or(i64::MAX),
    }
}

/// Microseconds since the Unix epoch, by the same system clock: the wall
/// clock the rest of the machine uses (D-158).
pub fn now_us() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_micros()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_micros()).unwrap_or(i64::MAX),
    }
}

/// CLOCK_MONOTONIC in nanoseconds (D-159): the clock a harness times a
/// trial by, which nothing can adjust or step, unlike the wall clock. Its
/// zero is arbitrary, so only differences between readings mean anything,
/// and only on this machine since its last start.
#[cfg(unix)]
// The fields' types vary between platforms; on some the conversion is none.
#[allow(clippy::useless_conversion)]
pub fn monotonic_ns() -> Option<i64> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes the timespec given, nothing else.
    let read = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    (read == 0).then(|| i64::from(now.tv_sec) * 1_000_000_000 + i64::from(now.tv_nsec))
}

#[cfg(not(unix))]
pub fn monotonic_ns() -> Option<i64> {
    None
}

/// Formats milliseconds since the epoch as RFC 3339 in UTC, with
/// milliseconds: `2026-12-19T12:00:03.200Z`.
pub fn format_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let of_day = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        of_day / 3_600_000,
        of_day / 60_000 % 60,
        of_day / 1_000 % 60,
        of_day % 1_000
    )
}

/// Parses an RFC 3339 time (`date-time`: a `T` or `t`, optional fraction,
/// `Z` or a numeric offset) to milliseconds since the epoch. Digits of the
/// fraction past milliseconds are dropped.
pub fn parse_ms(text: &str) -> Result<i64, String> {
    parse(text.as_bytes()).ok_or_else(|| format!("not an RFC 3339 time: {text:?}"))
}

fn parse(b: &[u8]) -> Option<i64> {
    fn digits(b: &[u8], from: usize, count: usize) -> Option<i64> {
        let part = b.get(from..from + count)?;
        part.iter().try_fold(0i64, |n, &c| {
            c.is_ascii_digit().then(|| n * 10 + i64::from(c - b'0'))
        })
    }
    let fixed = |at: usize, c: u8| b.get(at).map(|x| x.eq_ignore_ascii_case(&c)) == Some(true);
    let year = digits(b, 0, 4)?;
    let month = digits(b, 5, 2)?;
    let day = digits(b, 8, 2)?;
    let hour = digits(b, 11, 2)?;
    let minute = digits(b, 14, 2)?;
    let second = digits(b, 17, 2)?;
    if !(fixed(4, b'-') && fixed(7, b'-') && fixed(10, b'T') && fixed(13, b':') && fixed(16, b':'))
    {
        return None;
    }
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut at = 19;
    let mut millis = 0;
    if b.get(at) == Some(&b'.') {
        at += 1;
        let start = at;
        while b.get(at).is_some_and(u8::is_ascii_digit) {
            if at - start < 3 {
                millis = millis * 10 + i64::from(b[at] - b'0');
            }
            at += 1;
        }
        if at == start {
            return None;
        }
        for _ in (at - start)..3 {
            millis *= 10;
        }
    }
    let offset_minutes = match b.get(at)? {
        b'Z' | b'z' if at + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if at + 6 == b.len() && b[at + 3] == b':' => {
            let hours = digits(b, at + 1, 2)?;
            let minutes = digits(b, at + 4, 2)?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            let total = hours * 60 + minutes;
            if *sign == b'+' {
                total
            } else {
                -total
            }
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_minutes * 60;
    Some(seconds * 1_000 + millis)
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a date in the proleptic Gregorian calendar
/// (H. Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day counted from 1970-01-01; the inverse of
/// `days_from_civil`.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_utc_with_milliseconds() {
        assert_eq!(format_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_ms(1_798_243_203_200), "2026-12-26T00:00:03.200Z");
        assert_eq!(format_ms(951_782_400_000), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn parses_what_it_formats_and_the_vectors_times() {
        for ms in [
            0,
            1,
            999,
            951_782_400_000,
            1_798_243_203_200,
            4_102_444_799_999,
        ] {
            assert_eq!(parse_ms(&format_ms(ms)).unwrap(), ms);
        }
        let issued = parse_ms("2026-12-19T12:00:00.100Z").unwrap();
        let expires = parse_ms("2026-12-19T12:00:30.000Z").unwrap();
        assert_eq!(expires - issued, 29_900);
    }

    #[test]
    fn parses_offsets_and_fractions() {
        let z = parse_ms("2026-12-19T12:00:00Z").unwrap();
        assert_eq!(parse_ms("2026-12-19T13:30:00+01:30").unwrap(), z);
        assert_eq!(parse_ms("2026-12-19T10:00:00-02:00").unwrap(), z);
        assert_eq!(parse_ms("2026-12-19t12:00:00.5z").unwrap(), z + 500);
        assert_eq!(parse_ms("2026-12-19T12:00:00.123456Z").unwrap(), z + 123);
    }

    #[test]
    fn refuses_what_is_not_rfc3339() {
        for bad in [
            "",
            "2026-12-19",
            "2026-12-19T12:00:00",
            "2026-13-19T12:00:00Z",
            "2026-02-30T12:00:00Z",
            "2026-12-19T24:00:00Z",
            "2026-12-19T12:00:00.Z",
            "2026-12-19 12:00:00Z",
            "2026-12-19T12:00:00+0100",
        ] {
            assert!(parse_ms(bad).is_err(), "{bad} accepted");
        }
    }
}
