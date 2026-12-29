//! RFC 3339 timestamp parsing (with offsets and fractional seconds), instant
//! comparison and UTC formatting without external crates.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

/// A point in time as seconds and nanoseconds since the Unix epoch (UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Instant {
    pub seconds: i64,
    pub nanos: u32,
}

impl fmt::Display for Instant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:09}s since epoch", self.seconds, self.nanos)
    }
}

/// Parse an RFC 3339 timestamp into a UTC [`Instant`].
///
/// Accepts `YYYY-MM-DD[Tt]HH:MM:SS[.fraction](Z|z|±HH:MM)`; offsets are applied
/// so equal instants written with different offsets compare equal.
pub fn parse_rfc3339(value: &str) -> Option<Instant> {
    let bytes = value.as_bytes();
    // Shortest valid form: 2026-12-29T02:00:00Z = 20 bytes.
    if bytes.len() < 20 {
        return None;
    }
    let year = digits(bytes, 0, 4)? as i64;
    expect(bytes, 4, b'-')?;
    let month = digits(bytes, 5, 2)? as i64;
    expect(bytes, 7, b'-')?;
    let day = digits(bytes, 8, 2)? as i64;
    if bytes[10] != b'T' && bytes[10] != b't' {
        return None;
    }
    let hour = digits(bytes, 11, 2)? as i64;
    expect(bytes, 13, b':')?;
    let minute = digits(bytes, 14, 2)? as i64;
    expect(bytes, 16, b':')?;
    let second = digits(bytes, 17, 2)? as i64;
    let mut offset = 19usize;

    let mut nanos: u32 = 0;
    if bytes.get(offset) == Some(&b'.') {
        offset += 1;
        let start = offset;
        while offset < bytes.len() && bytes[offset].is_ascii_digit() {
            offset += 1;
        }
        if offset == start {
            return None;
        }
        let digits_text = &value[start..offset];
        let mut padded = digits_text.chars().take(9).collect::<String>();
        while padded.len() < 9 {
            padded.push('0');
        }
        nanos = padded.parse::<u32>().ok()?;
    }

    let zone = value.get(offset..)?;
    let offset_seconds: i64 = if zone == "Z" || zone == "z" {
        0
    } else {
        let zone_bytes = zone.as_bytes();
        if zone_bytes.len() != 6
            || (zone_bytes[0] != b'+' && zone_bytes[0] != b'-')
            || zone_bytes[3] != b':'
        {
            return None;
        }
        let offset_hours = digits(zone_bytes, 1, 2)? as i64;
        let offset_minutes = digits(zone_bytes, 4, 2)? as i64;
        let magnitude = offset_hours * 3600 + offset_minutes * 60;
        if zone_bytes[0] == b'+' {
            magnitude
        } else {
            -magnitude
        }
    };

    if !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
    {
        return None;
    }

    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset_seconds;
    Some(Instant { seconds, nanos })
}

/// The current UTC time formatted as RFC 3339 with second precision.
pub fn now_utc_rfc3339() -> String {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format_utc(duration.as_secs() as i64)
}

/// Format seconds since the Unix epoch as RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn format_utc(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let remainder = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = remainder / 3600;
    let minute = (remainder % 3600) / 60;
    let second = remainder % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn digits(bytes: &[u8], start: usize, length: usize) -> Option<u32> {
    let slice = bytes.get(start..start + length)?;
    if !slice.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut value = 0u32;
    for byte in slice {
        value = value * 10 + u32::from(byte - b'0');
    }
    Some(value)
}

fn expect(bytes: &[u8], index: usize, expected: u8) -> Option<()> {
    if bytes.get(index) == Some(&expected) {
        Some(())
    } else {
        None
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Proleptic Gregorian date for days since 1970-01-01 (Howard Hinnant's
/// `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_utc_and_offsets_to_the_same_instant() {
        let utc = parse_rfc3339("2027-01-01T00:00:00Z").unwrap();
        let offset = parse_rfc3339("2027-01-01T08:00:00+08:00").unwrap();
        let negative = parse_rfc3339("2026-12-31T19:00:00-05:00").unwrap();
        assert_eq!(utc, offset);
        assert_eq!(utc, negative);
    }

    #[test]
    fn orders_instants_correctly() {
        let earlier = parse_rfc3339("2026-12-31T23:59:59Z").unwrap();
        let expiry = parse_rfc3339("2027-01-01T08:00:00+08:00").unwrap();
        let later = parse_rfc3339("2027-01-01T00:00:01Z").unwrap();
        assert!(earlier < expiry);
        assert!(expiry < later);
        assert_eq!(
            parse_rfc3339("2026-12-29T02:00:00.5Z").unwrap().nanos,
            500_000_000
        );
    }

    #[test]
    fn rejects_malformed_timestamps() {
        assert!(parse_rfc3339("2026-12-29").is_none());
        assert!(parse_rfc3339("yesterday").is_none());
        assert!(parse_rfc3339("2026-12-29T02:00:00").is_none());
        assert!(parse_rfc3339("2026-12-29T02:00:00.Z").is_none());
        assert!(parse_rfc3339("2026-12-29T25:00:00Z").is_none());
    }

    #[test]
    fn formats_utc_roundtrip() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_798_502_400), "2026-12-29T00:00:00Z");
        let instant = parse_rfc3339("2026-12-29T02:00:00Z").unwrap();
        assert_eq!(format_utc(instant.seconds), "2026-12-29T02:00:00Z");
        assert!(parse_rfc3339(&now_utc_rfc3339()).is_some());
    }
}
