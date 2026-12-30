//! Unified timestamp and duration parsers for quota payloads and headers.
//!
//! Pure-Rust parsing avoids extra crate dependencies while handling:
//! - Unix seconds and Unix milliseconds (`>= 100_000_000_000`)
//! - ISO-8601 / RFC3339 timestamps (UTC `Z` or `±HH:MM` / `±HHMM` offsets)
//! - OpenAI-style composite durations (`12ms`, `1s`, `500ms`, `6m0s`, `1h2m3.5s`, `2d3h`)

use std::time::Duration;

use serde_json::Value;

/// Threshold above which an epoch timestamp is treated as Unix milliseconds.
const UNIX_MS_THRESHOLD: f64 = 100_000_000_000.0;

/// Parse a JSON number or string timestamp into positive Unix seconds.
pub fn parse_timestamp_value(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_f64().and_then(unix_seconds_from_number),
        Value::String(text) => parse_timestamp_str(text),
        _ => None,
    }
}

/// Parse a string timestamp (Unix seconds, Unix milliseconds, or RFC3339 / ISO-8601)
/// into positive Unix seconds.
pub fn parse_timestamp_str(input: &str) -> Option<i64> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(number) = trimmed.parse::<f64>() {
        return unix_seconds_from_number(number);
    }
    parse_rfc3339_unix_secs(trimmed).filter(|&secs| secs > 0)
}

/// Parse an OpenAI-style composite duration string into a [`Duration`].
///
/// Accepts concatenated `<number><unit>` segments using `d`, `h`, `m`, `s`,
/// `ms`, `us`, `µs`, `μs`, or `ns` (for example `"12ms"`, `"1s"`, `"6m0s"`,
/// `"1h2m3.5s"`, `"2d3h"`). Bare numbers without units return `None`.
pub fn parse_duration_str(input: &str) -> Option<Duration> {
    let mut rest = input.trim();
    if rest.is_empty() {
        return None;
    }

    let mut total_secs = 0.0_f64;
    let mut segments = 0_usize;

    while !rest.is_empty() {
        let num_end = rest
            .find(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
            .unwrap_or(rest.len());
        if num_end == 0 || num_end == rest.len() {
            return None;
        }
        let num_str = &rest[..num_end];
        let amount = num_str.parse::<f64>().ok()?;
        if !amount.is_finite() || amount < 0.0 {
            return None;
        }
        rest = &rest[num_end..];

        let unit_end = rest
            .find(|ch: char| ch.is_ascii_digit() || ch == '.')
            .unwrap_or(rest.len());
        if unit_end == 0 {
            return None;
        }
        let unit = &rest[..unit_end];
        let multiplier = match unit {
            "ns" => 1e-9,
            "us" | "µs" | "μs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3_600.0,
            "d" => 86_400.0,
            _ => return None,
        };
        total_secs += amount * multiplier;
        if !total_secs.is_finite() {
            return None;
        }
        rest = &rest[unit_end..];
        segments += 1;
    }

    if segments == 0 {
        return None;
    }
    Duration::try_from_secs_f64(total_secs).ok()
}

/// Parse a reset header value as either a relative duration (`now_unix + ceil(secs)`)
/// or an absolute Unix/RFC3339 timestamp.
pub fn parse_reset_header_at(input: &str, now_unix: i64) -> Option<i64> {
    if let Some(duration) = parse_duration_str(input) {
        let ceil_secs = duration
            .as_secs()
            .saturating_add(u64::from(duration.subsec_nanos() > 0));
        let delta = i64::try_from(ceil_secs).unwrap_or(i64::MAX);
        return Some(now_unix.saturating_add(delta));
    }
    parse_timestamp_str(input)
}

/// Format a Unix timestamp in seconds as an RFC3339 UTC string (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn format_rfc3339_utc(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn unix_seconds_from_number(value: f64) -> Option<i64> {
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    let seconds = if value >= UNIX_MS_THRESHOLD {
        (value / 1_000.0).floor()
    } else {
        value.round()
    };
    if !seconds.is_finite() || seconds <= 0.0 || seconds > i64::MAX as f64 {
        return None;
    }
    Some(seconds as i64)
}

fn parse_rfc3339_unix_secs(input: &str) -> Option<i64> {
    let bytes = input.as_bytes();
    // Minimum form: YYYY-MM-DDTHH:MM:SSZ (20 bytes)
    if bytes.len() < 20 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }

    let year = parse_u32_digits(&bytes[0..4])? as i64;
    let month = parse_u32_digits(&bytes[5..7])?;
    let day = parse_u32_digits(&bytes[8..10])?;
    let hour = parse_u32_digits(&bytes[11..13])?;
    let minute = parse_u32_digits(&bytes[14..16])?;
    let second = parse_u32_digits(&bytes[17..19])?;

    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut pos = 19;
    // Optional fractional seconds (`.123456...`)
    if pos < bytes.len() && bytes[pos] == b'.' {
        pos += 1;
        let frac_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == frac_start {
            return None;
        }
    }

    let tz = &bytes[pos..];
    let offset_secs: i64 = match tz {
        [b'Z'] | [b'z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            parse_tz_offset(*sign, &[*h1, *h2], &[*m1, *m2])?
        }
        [sign @ (b'+' | b'-'), h1, h2, m1, m2] => parse_tz_offset(*sign, &[*h1, *h2], &[*m1, *m2])?,
        _ => return None,
    };

    let days = days_from_civil(year, month, day);
    let secs_in_day = i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second.min(59));
    days.checked_mul(86_400)?
        .checked_add(secs_in_day)?
        .checked_sub(offset_secs)
}

fn parse_tz_offset(sign: u8, hours: &[u8], minutes: &[u8]) -> Option<i64> {
    let hh = parse_u32_digits(hours)?;
    let mm = parse_u32_digits(minutes)?;
    if hh > 23 || mm > 59 {
        return None;
    }
    let total = i64::from(hh) * 3_600 + i64::from(mm) * 60;
    Some(if sign == b'-' { -total } else { total })
}

fn parse_u32_digits(slice: &[u8]) -> Option<u32> {
    let mut acc = 0_u32;
    for &byte in slice {
        if !byte.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
    }
    Some(acc)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Howard Hinnant's days-to-civil algorithm (inverse of [`days_from_civil`]).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}
