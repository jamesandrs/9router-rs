use std::path::Path;

/// Local timezone for day/month keys: a fixed offset, or `TZif`
/// transitions read from the system zoneinfo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tz {
    /// Fixed offset east of UTC, in seconds.
    Fixed(i32),
    /// `(transition unix seconds, offset seconds)` sorted, plus
    /// the offset before the first transition.
    Zone {
        transitions: Vec<(i64, i32)>,
        initial: i32,
    },
}

impl Tz {
    /// A fixed-offset zone (the recording injects these).
    #[must_use]
    pub const fn fixed(offset_seconds: i32) -> Self {
        Self::Fixed(offset_seconds)
    }

    /// The process local zone: `TZ` env (zone name, `:path`, or a
    /// POSIX `NAMEoffset` string without DST rules), else
    /// `/etc/localtime`, else UTC. `TZ=""` is UTC, as in Go.
    #[must_use]
    pub fn local() -> Self {
        match std::env::var_os("TZ") {
            None => Self::from_tzif_file(Path::new("/etc/localtime")).unwrap_or(Self::Fixed(0)),
            Some(value) => {
                let value = value.to_string_lossy().into_owned();
                if value.is_empty() {
                    return Self::Fixed(0);
                }
                let name = value.strip_prefix(':').unwrap_or(&value);
                if name.starts_with('/') {
                    if let Some(tz) = Self::from_tzif_file(Path::new(name)) {
                        return tz;
                    }
                } else {
                    for dir in [
                        "/usr/share/zoneinfo",
                        "/usr/share/lib/zoneinfo",
                        "/system/usr/share/zoneinfo",
                    ] {
                        if let Some(tz) = Self::from_tzif_file(&Path::new(dir).join(name)) {
                            return tz;
                        }
                    }
                }
                parse_posix_tz(name).unwrap_or(Self::Fixed(0))
            }
        }
    }

    fn from_tzif_file(path: &Path) -> Option<Self> {
        parse_tzif(&std::fs::read(path).ok()?)
    }

    /// Offset east of UTC, in seconds, at a unix-ms instant.
    #[must_use]
    pub fn offset_at(&self, ts_ms: i64) -> i64 {
        match self {
            Self::Fixed(offset) => i64::from(*offset),
            Self::Zone {
                transitions,
                initial,
            } => {
                let secs = ts_ms.div_euclid(1000);
                let mut offset = *initial;
                for (at, next) in transitions {
                    if secs < *at {
                        break;
                    }
                    offset = *next;
                }
                i64::from(offset)
            }
        }
    }

    pub(crate) fn day_start_ms(&self, year: i64, month: u32, day: u32) -> i64 {
        let civil = days_from_civil(year, month, day) * 86_400_000;
        // Local midnight: refine once so a DST transition near
        // midnight uses the offset in effect at midnight.
        let guess = civil - self.offset_at(civil) * 1000;
        civil - self.offset_at(guess) * 1000
    }
}

/// POSIX `TZ` without DST rules: `WIB-7`, `EST5`, `<+07>-7`,
/// `CST-8:30`. The offset sign is inverted (hours west of UTC).
pub(super) fn parse_posix_tz(value: &str) -> Option<Tz> {
    let rest = if let Some(stripped) = value.strip_prefix('<') {
        let end = stripped.find('>')?;
        &stripped[end + 1..]
    } else {
        value.trim_start_matches(|c: char| c.is_ascii_alphabetic())
    };
    if rest.is_empty() || rest.len() == value.len() {
        return None;
    }
    let (sign, digits) = match rest.strip_prefix('-') {
        Some(digits) => (1_i64, digits),
        None => (-1_i64, rest.strip_prefix('+').unwrap_or(rest)),
    };
    let mut parts = digits.split(':');
    let hours: i64 = parts.next()?.parse().ok()?;
    let minutes: i64 = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    let seconds: i64 = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    if hours > 24 || minutes > 59 || seconds > 59 {
        return None;
    }
    let offset = sign * (hours * 3600 + minutes * 60 + seconds);
    Some(Tz::Fixed(i32::try_from(offset).ok()?))
}

/// Parse a `TZif` file (v1/v2/v3) into transitions + offsets.
pub(super) fn parse_tzif(data: &[u8]) -> Option<Tz> {
    fn u32_at(data: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
    }
    fn i32_at(data: &[u8], at: usize) -> Option<i32> {
        Some(i32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
    }
    if data.get(..4)? != b"TZif" {
        return None;
    }
    let version = *data.get(4)?;
    // Header counts: isutcnt, isstdcnt, leapcnt, timecnt, typecnt, charcnt.
    let counts = |at: usize| -> Option<[usize; 6]> {
        let mut out = [0_usize; 6];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = usize::try_from(u32_at(data, at + 20 + i * 4)?).ok()?;
        }
        Some(out)
    };
    let block_len = |c: [usize; 6], wide: bool| {
        c[3] * if wide { 8 } else { 4 } // transition times
            + c[3] // transition type indices
            + c[4] * 6 // ttinfo records
            + c[5] // abbreviation chars
            + c[2] * if wide { 12 } else { 8 } // leap records
            + c[1] // std/wall indicators
            + c[0] // UT indicators
    };
    let first = counts(0)?;
    let (header, wide) = if version == 0 || version == b'1' {
        (0, false)
    } else {
        (44 + block_len(first, false), true)
    };
    let c = counts(header)?;
    let mut at = header + 44;
    let timecnt = c[3];
    let typecnt = c[4];
    if typecnt == 0 {
        return None;
    }
    let mut times = Vec::with_capacity(timecnt);
    for _ in 0..timecnt {
        if wide {
            times.push(i64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?));
            at += 8;
        } else {
            times.push(i64::from(i32_at(data, at)?));
            at += 4;
        }
    }
    let indices: Vec<usize> = data
        .get(at..at + timecnt)?
        .iter()
        .map(|b| usize::from(*b))
        .collect();
    at += timecnt;
    let mut offsets = Vec::with_capacity(typecnt);
    let mut is_dst = Vec::with_capacity(typecnt);
    for _ in 0..typecnt {
        offsets.push(i32_at(data, at)?);
        is_dst.push(*data.get(at + 4)? != 0);
        at += 6;
    }
    let initial = offsets
        .iter()
        .zip(&is_dst)
        .find(|(_, dst)| !**dst)
        .map_or(offsets[0], |(offset, _)| *offset);
    let transitions = times
        .into_iter()
        .zip(indices)
        .map(|(time, index)| (time, *offsets.get(index).unwrap_or(&initial)))
        .collect();
    Some(Tz::Zone {
        transitions,
        initial,
    })
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's
/// algorithm), and its inverse.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = i64::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { y + 1 } else { y },
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

pub(crate) fn local_civil(tz: &Tz, ts_ms: i64) -> (i64, u32, u32) {
    let local_ms = ts_ms.wrapping_add(tz.offset_at(ts_ms) * 1000);
    civil_from_days(local_ms.div_euclid(86_400_000))
}

pub(super) fn month_key_of(tz: &Tz, ts_ms: i64) -> String {
    let (year, month, _) = local_civil(tz, ts_ms);
    format!("{year}-{month:02}")
}

pub(super) fn day_key_of(tz: &Tz, ts_ms: i64) -> String {
    let (year, month, day) = local_civil(tz, ts_ms);
    format!("{year}-{month:02}-{day:02}")
}

pub(crate) fn day_start_of(tz: &Tz, ts_ms: i64) -> i64 {
    let (year, month, day) = local_civil(tz, ts_ms);
    tz.day_start_ms(year, month, day)
}

/// `windowStart`: `"all"` is 0, `"today"` local midnight,
/// `"7d"`/`"30d"` that many local days including today, anything
/// else 60d (the original's else-branch; the server defaults a
/// missing window to `"all"`).
#[must_use]
pub fn window_start(tz: &Tz, window: &str, now_ms: i64) -> i64 {
    match window {
        "all" => return 0,
        "today" => return day_start_of(tz, now_ms),
        _ => {}
    }
    let days: i64 = match window {
        "7d" => 7,
        "30d" => 30,
        _ => 60,
    };
    day_start_of(tz, now_ms.wrapping_sub((days - 1) * 24 * 60 * 60 * 1000))
}

pub(super) fn parse_day_start(tz: &Tz, day: &str) -> Option<i64> {
    let mut parts = day.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let date: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&date) {
        return None;
    }
    // Go time.ParseInLocation rejects out-of-range dates such as
    // Feb 30; round-trip to check.
    let start = tz.day_start_ms(year, month, date);
    if local_civil(tz, start) != (year, month, date) {
        return None;
    }
    Some(start)
}
