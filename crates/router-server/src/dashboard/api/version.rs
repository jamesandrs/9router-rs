//! Version view + RFC3339 time helpers.

use serde_json::{Value, json};

// ---------- misc reads ----------

/// `GET /api/version`: no update check runs here, so latest
/// is current and the download fields are empty. `os`/`arch`
/// use Go spellings (`darwin`, `amd64`, `arm64`).
#[must_use]
pub fn version_view(current: &str, os: &str, arch: &str, now_ms: i64) -> Value {
    json!({
        "currentVersion": current,
        "latestVersion": current,
        "hasUpdate": false,
        "downloadUrl": "",
        "releaseNotes": "",
        "goVersion": "",
        "os": match os {
            "macos" => "darwin",
            other => other,
        },
        "arch": match arch {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            other => other,
        },
        "checkedAt": format_rfc3339(now_ms),
    })
}

// ---------- time ----------

/// Days since 1970-01-01 for a civil date (Howard Hinnant's
/// algorithm, as in `activity`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let mp = i64::from((month + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// UTC RFC3339 (`2026-12-22T05:44:02Z`) for an epoch-ms
/// instant; Go `time.RFC3339` on a UTC time.
#[must_use]
pub fn format_rfc3339(now_ms: i64) -> String {
    let days = now_ms.div_euclid(86_400_000);
    let day_ms = now_ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (
        day_ms / 3_600_000,
        day_ms % 3_600_000 / 60_000,
        day_ms % 60_000 / 1000,
    );
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Parse an RFC3339 timestamp to epoch ms. Accepts the Go
/// `time.RFC3339`/`RFC3339Nano` shape: `T` separator,
/// optional fractional seconds, `Z` or `±HH:MM` offset.
pub fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let num = |range: std::ops::Range<usize>| -> Option<i64> { text.get(range)?.parse().ok() };
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut rest = &text[19..];
    let mut frac_ms = 0_i64;
    if let Some(stripped) = rest.strip_prefix('.') {
        let digits: String = stripped.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return None;
        }
        let mut padded = digits.clone();
        while padded.len() < 3 {
            padded.push('0');
        }
        frac_ms = padded[..3].parse().ok()?;
        rest = &stripped[digits.len()..];
    }
    let offset_ms = if rest == "Z" {
        0
    } else {
        let sign = match rest.as_bytes().first() {
            Some(b'+') => 1_i64,
            Some(b'-') => -1,
            _ => return None,
        };
        if rest.len() != 6 || rest.as_bytes()[3] != b':' {
            return None;
        }
        let hours: i64 = rest[1..3].parse().ok()?;
        let minutes: i64 = rest[4..6].parse().ok()?;
        if hours > 23 || minutes > 59 {
            return None;
        }
        sign * (hours * 60 + minutes) * 60_000
    };
    let month_u = u32::try_from(month).ok()?;
    let day_u = u32::try_from(day).ok()?;
    // Reject overflowed civil dates (Feb 31) the way Go does.
    if civil_from_days(days_from_civil(year, month_u, day_u)) != (year, month_u, day_u) {
        return None;
    }
    Some(
        days_from_civil(year, month_u, day_u) * 86_400_000
            + (hour * 3600 + minute * 60 + second) * 1000
            + frac_ms
            - offset_ms,
    )
}
